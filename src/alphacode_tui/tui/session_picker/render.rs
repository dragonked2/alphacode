use super::*;
use ratatui::widgets::{HighlightSpacing, Wrap};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

struct SessionItemRender<'a> {
    is_selected: bool,
    spinner_frame: usize,
    width: usize,
    max_rows: usize,
    now: &'a chrono::DateTime<chrono::Utc>,
    now_system: &'a std::time::SystemTime,
    presence: Option<&'a crate::session::SessionPresence>,
    highlight_tokens: &'a [String],
}

pub(super) fn truncate_picker_text(text: &str, max_width: usize, keep_end: bool) -> String {
    if max_width == 0 {
        return String::new();
    }
    if text.width() <= max_width {
        return text.to_owned();
    }
    let budget = max_width.saturating_sub(1);
    let mut width = 0;
    if keep_end {
        let mut start = text.len();
        for (index, grapheme) in text.grapheme_indices(true).rev() {
            let next = grapheme.width();
            if width + next > budget {
                break;
            }
            width += next;
            start = index;
        }
        format!("…{}", &text[start..])
    } else {
        let mut end = 0;
        for (index, grapheme) in text.grapheme_indices(true) {
            let next = grapheme.width();
            if width + next > budget {
                break;
            }
            width += next;
            end = index + grapheme.len();
        }
        format!("{}…", &text[..end])
    }
}

impl SessionPicker {
    fn running_spinner_frame() -> usize {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .saturating_div(u128::from(
                crate::alphacode_tui_render::swarm_gallery::STRIP_SPINNER_FRAME_MS,
            )) as usize
    }

    pub(super) fn crash_reason_line(session: &SessionInfo) -> Option<Line<'static>> {
        let reason = match &session.status {
            SessionStatus::Crashed { message } => message
                .as_deref()
                .unwrap_or("Unexpected termination (no additional details)"),
            _ => return None,
        };

        let reason_display = truncate_picker_text(reason, 54, false);

        Some(Line::from(vec![Span::styled(
            format!("reason: {}", reason_display),
            Style::default().fg(role_color(Role::Error)),
        )]))
    }

    pub(super) fn format_estimated_tokens(tokens: usize) -> String {
        if tokens < 1_000 {
            return format!("~{} tok", tokens);
        }

        const UNITS: &[(f64, &str)] = &[
            (1.0, ""),
            (1_000.0, "k"),
            (1_000_000.0, "M"),
            (1_000_000_000.0, "B"),
            (1_000_000_000_000.0, "T"),
            (1_000_000_000_000_000.0, "P"),
            (1_000_000_000_000_000_000.0, "E"),
        ];

        let tokens = tokens as f64;
        let mut unit_idx = 0;
        while unit_idx + 1 < UNITS.len() && tokens >= UNITS[unit_idx + 1].0 {
            unit_idx += 1;
        }

        loop {
            let value = tokens / UNITS[unit_idx].0;
            let decimals = if value < 10.0 { 1 } else { 0 };
            let rounded = if decimals == 1 {
                (value * 10.0).round() / 10.0
            } else {
                value.round()
            };

            if rounded >= 1000.0 && unit_idx + 1 < UNITS.len() {
                unit_idx += 1;
                continue;
            }

            let value_display = if decimals == 1 && (rounded.fract()).abs() > f64::EPSILON {
                format!("{rounded:.1}")
            } else {
                format!("{rounded:.0}")
            };
            return format!("~{}{} tok", value_display, UNITS[unit_idx].1);
        }
    }

    /// Normalized search tokens used for highlighting, or an empty vec when there
    /// is no active search. Mirrors the matcher's tokenization so highlighting and
    /// filtering agree on what counts as a match.
    pub(super) fn active_highlight_tokens(&self) -> std::sync::Arc<[String]> {
        let mut cached = self.cached_highlight_tokens.borrow_mut();
        if cached.0 != self.search_query {
            cached.1 = super::loading::search_query_tokens(&self.search_query).into();
            cached.0.clone_from(&self.search_query);
        }
        std::sync::Arc::clone(&cached.1)
    }

    /// Split `text` into spans, applying `base` to non-matching segments and a
    /// distinct highlight style to case-insensitive occurrences of any of the
    /// `tokens`. Tokens are matched independently (logical OR for highlighting),
    /// matching the AND-token filter's notion of "this word matched". Overlapping
    /// or adjacent matches are merged via a per-character highlight mask.
    pub(super) fn highlight_spans(
        text: &str,
        tokens: &[String],
        base: Style,
    ) -> Vec<Span<'static>> {
        if tokens.is_empty() || text.is_empty() {
            return vec![Span::styled(text.to_string(), base)];
        }

        if text.is_ascii() && tokens.iter().all(|token| token.is_ascii()) {
            let bytes = text.as_bytes();
            let mut ranges = Vec::new();
            for token in tokens.iter().filter(|token| !token.is_empty()) {
                let needle = token.as_bytes();
                if needle.len() > bytes.len() {
                    continue;
                }
                ranges.extend(
                    bytes
                        .windows(needle.len())
                        .enumerate()
                        .filter(|(_, window)| window.eq_ignore_ascii_case(needle))
                        .map(|(start, _)| (start, start + needle.len())),
                );
            }
            if ranges.is_empty() {
                return vec![Span::styled(text.to_string(), base)];
            }

            ranges.sort_unstable_by_key(|&(start, _)| start);
            let highlight = base
                .fg(role_color(Role::Accent))
                .add_modifier(Modifier::BOLD);
            let mut spans = Vec::with_capacity(ranges.len() * 2 + 1);
            let mut cursor = 0;
            let mut current = ranges[0];
            for &(start, end) in ranges.iter().skip(1) {
                if start <= current.1 {
                    current.1 = current.1.max(end);
                } else {
                    if cursor < current.0 {
                        spans.push(Span::styled(text[cursor..current.0].to_string(), base));
                    }
                    spans.push(Span::styled(
                        text[current.0..current.1].to_string(),
                        highlight,
                    ));
                    cursor = current.1;
                    current = (start, end);
                }
            }
            if cursor < current.0 {
                spans.push(Span::styled(text[cursor..current.0].to_string(), base));
            }
            spans.push(Span::styled(
                text[current.0..current.1].to_string(),
                highlight,
            ));
            if cursor.max(current.1) < text.len() {
                spans.push(Span::styled(
                    text[cursor.max(current.1)..].to_string(),
                    base,
                ));
            }
            return spans;
        }

        use unicode_segmentation::UnicodeSegmentation;

        let lower = text.to_lowercase();
        let mut mask = vec![false; lower.len()];
        let mut any = false;
        for token in tokens {
            if token.is_empty() {
                continue;
            }
            // Advance one scalar after each hit so overlapping matches survive.
            let mut offset = 0;
            while let Some(found) = lower[offset..].find(token.as_str()) {
                let start = offset + found;
                mask[start..start + token.len()].fill(true);
                any = true;
                let Some(character) = lower[start..].chars().next() else {
                    break;
                };
                offset = start + character.len_utf8();
            }
        }
        if !any {
            return vec![Span::styled(text.to_string(), base)];
        }

        let highlight = base
            .fg(role_color(Role::Accent))
            .add_modifier(Modifier::BOLD);
        let mut spans = Vec::new();
        let mut lower_offset = 0;
        let mut segment_start = 0;
        let mut previous_hot = None;
        // Project lowercase byte offsets onto whole original graphemes, even
        // when a scalar expands on lowercasing. Never split a joined glyph.
        for (offset, grapheme) in text.grapheme_indices(true) {
            let lower_len: usize = grapheme
                .chars()
                .flat_map(char::to_lowercase)
                .map(char::len_utf8)
                .sum();
            let hot = mask[lower_offset..lower_offset + lower_len]
                .iter()
                .any(|hot| *hot);
            if let Some(previous) = previous_hot
                && previous != hot
            {
                spans.push(Span::styled(
                    text[segment_start..offset].to_string(),
                    if previous { highlight } else { base },
                ));
                segment_start = offset;
            }
            previous_hot = Some(hot);
            lower_offset += lower_len;
        }
        spans.push(Span::styled(
            text[segment_start..].to_string(),
            if previous_hot == Some(true) {
                highlight
            } else {
                base
            },
        ));
        spans
    }

    fn primary_title(session: &SessionInfo) -> &str {
        let title = session.title.trim();
        let short_name = session.short_name.trim();
        if title.is_empty() { short_name } else { title }
    }

    fn render_session_item_lines(
        &self,
        session: &SessionInfo,
        item: &SessionItemRender<'_>,
    ) -> Vec<Line<'static>> {
        let is_selected = item.is_selected;
        let spinner_frame = item.spinner_frame;
        let width = item.width;
        let max_rows = item.max_rows;
        let now = item.now;
        let now_system = item.now_system;
        let presence = item.presence;
        let highlight_tokens = item.highlight_tokens;
        let dim = role_color(Role::MutedText);
        let dimmer = role_color(Role::Dim);
        let user_clr = role_color(Role::User);
        let accent = role_color(Role::Accent);
        let batch_restore = role_color(Role::Error);

        let in_batch_restore = self.crashed_session_ids.contains(&session.id);
        let is_marked = self.selected_session_ids.contains(&session.id);
        let same_dir = self.session_in_current_dir(session);
        let same_dir_clr = role_color(Role::Success);

        let name_style = if is_selected {
            Style::default()
                .fg(role_color(Role::Accent))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(role_color(Role::AiText))
        };

        let canary_marker = if session.is_canary { " 🔬" } else { "" };
        let debug_marker = if session.is_debug { " 🧪" } else { "" };
        let saved_marker = if session.saved { " 📌" } else { "" };
        let selection_style = Style::default()
            .fg(role_color(Role::Success))
            .add_modifier(Modifier::BOLD);

        let time_ago = super::format_time_ago_at(session.last_message_time, now);
        // Live presence (a running process owns this session) takes precedence
        // over the persisted snapshot status: it distinguishes sessions still
        // working on a response from ones ready for input, which the stored
        // `SessionStatus::Active` alone cannot.
        let is_current = self.session_is_current(session);
        let live_badge = if let Some(presence) = presence {
            if session.source == SessionSource::ClaudeCode {
                Some(("●", role_color(Role::Info), "live Claude".to_string()))
            } else if presence.streaming {
                let duration = presence
                    .streaming_since
                    .and_then(|since| now_system.duration_since(since).ok());
                let label = match duration {
                    Some(elapsed) => format!("working {}", format_short_duration(elapsed)),
                    None => "working".to_string(),
                };
                Some((
                    crate::alphacode_tui_render::swarm_gallery::STRIP_SPINNER_FRAMES[spinner_frame
                        % crate::alphacode_tui_render::swarm_gallery::STRIP_SPINNER_FRAMES.len()],
                    role_color(Role::Warning),
                    label,
                ))
            } else {
                Some(("●", role_color(Role::Success), "ready".to_string()))
            }
        } else {
            None
        };
        let (status_icon, status_color, time_label) = match live_badge {
            Some(badge) => badge,
            None => match &session.status {
                SessionStatus::Active => ("▶", role_color(Role::Success), "active".to_string()),
                SessionStatus::Closed => ("✓", dim, format!("closed {}", time_ago)),
                SessionStatus::Crashed { .. } => (
                    "💥",
                    role_color(Role::Error),
                    format!("crashed {}", time_ago),
                ),
                SessionStatus::Reloaded => ("🔄", user_clr, format!("reloaded {}", time_ago)),
                SessionStatus::Compacted => (
                    "📦",
                    role_color(Role::Warning),
                    format!("compacted {}", time_ago),
                ),
                SessionStatus::RateLimited => ("⏳", accent, format!("rate-limited {}", time_ago)),
                SessionStatus::Error { .. } => (
                    "❌",
                    role_color(Role::Error),
                    format!("errored {}", time_ago),
                ),
            },
        };

        let status_word = time_label.split_whitespace().next().unwrap_or_default();
        let status = format!("{status_icon} {time_label}");
        let status = if width >= status.width() + 16 {
            status
        } else if width >= status_word.width() + 10 {
            status_word.to_owned()
        } else {
            String::new()
        };
        let icon = if width >= 36 {
            format!("{} ", session.icon)
        } else {
            String::new()
        };
        let marker = if is_marked { "● " } else { "" };
        let title_width = width
            .saturating_sub(marker.width() + icon.width())
            .saturating_sub(if status.is_empty() {
                0
            } else {
                status.width() + 2
            });
        let title = truncate_picker_text(Self::primary_title(session), title_width, false);
        let mut summary = vec![
            Span::styled(marker, selection_style),
            Span::styled(icon, Style::default().fg(accent)),
        ];
        summary.extend(Self::highlight_spans(&title, highlight_tokens, name_style));
        if !status.is_empty() {
            summary.push(Span::raw(
                " ".repeat(title_width.saturating_sub(title.width()) + 2),
            ));
            summary.push(Span::styled(status, Style::default().fg(status_color)));
        }
        let mut rows = vec![Line::from(summary)];
        if max_rows == 1 {
            return rows;
        }

        let mut metadata = Vec::new();
        if is_current {
            metadata.push(Span::styled("current  ", Style::default().fg(accent)));
        }
        if same_dir {
            metadata.push(Span::styled("here  ", Style::default().fg(same_dir_clr)));
        }
        if let Some(source_badge) = session.source.badge() {
            metadata.push(Span::styled(
                format!("{source_badge}  "),
                Style::default().fg(dim),
            ));
        }
        if in_batch_restore {
            metadata.push(Span::styled(
                "restore group  ",
                Style::default().fg(batch_restore),
            ));
        }
        metadata.extend([
            Span::styled(
                canary_marker,
                Style::default().fg(role_color(Role::Warning)),
            ),
            Span::styled(
                debug_marker,
                Style::default().fg(role_color(Role::MutedText)),
            ),
            Span::styled(saved_marker, Style::default().fg(role_color(Role::Accent))),
        ]);
        if let Some(ref label) = session.save_label {
            let label_style = Style::default().fg(role_color(Role::Accent));
            metadata.push(Span::styled("  \"", label_style));
            metadata.extend(Self::highlight_spans(label, highlight_tokens, label_style));
            metadata.push(Span::styled("\"", label_style));
        }
        if metadata.iter().any(|span| !span.content.is_empty()) {
            rows.push(Line::from(metadata));
        }
        if !is_selected || rows.len() == max_rows {
            return rows;
        }

        if rows.len() < max_rows
            && let Some(reason_line) = Self::crash_reason_line(session)
        {
            rows.push(reason_line);
        }
        if rows.len() < max_rows
            && let Some(prompt) = session.first_user_prompt.as_deref().map(str::trim)
            && !prompt.is_empty()
        {
            let prompt = prompt.replace('\n', " ");
            let prompt_display = truncate_picker_text(&prompt, 72, false);
            let mut prompt_spans = vec![Span::styled("prompt: ", Style::default().fg(dimmer))];
            prompt_spans.extend(Self::highlight_spans(
                &prompt_display,
                highlight_tokens,
                Style::default().fg(role_color(Role::AiText)),
            ));
            rows.push(Line::from(prompt_spans));
        }
        if rows.len() < max_rows {
            let tokens_display = Self::format_estimated_tokens(session.estimated_tokens);
            let line2 = if session.message_count > 0
                && session.user_message_count == 0
                && session.assistant_message_count == 0
            {
                Line::from(vec![
                    Span::styled(
                        format!("{}", session.message_count),
                        Style::default().fg(user_clr),
                    ),
                    Span::styled(" messages", Style::default().fg(dimmer)),
                    Span::styled(" · ", Style::default().fg(dimmer)),
                    Span::styled(tokens_display, Style::default().fg(dimmer)),
                ])
            } else {
                Line::from(vec![
                    Span::styled(
                        format!("{}", session.user_message_count),
                        Style::default().fg(user_clr),
                    ),
                    Span::styled(" user", Style::default().fg(dimmer)),
                    Span::styled(" · ", Style::default().fg(dimmer)),
                    Span::styled(
                        format!("{}", session.assistant_message_count),
                        Style::default().fg(role_color(Role::Success)),
                    ),
                    Span::styled(" assistant", Style::default().fg(dimmer)),
                    Span::styled(" · ", Style::default().fg(dimmer)),
                    Span::styled(tokens_display, Style::default().fg(dimmer)),
                ])
            };
            rows.push(line2);
        }
        if rows.len() < max_rows {
            let created_ago = super::format_time_ago_at(session.created_at, now);
            let dir_part = if let Some(ref dir) = session.working_dir {
                let dir_display = truncate_picker_text(dir, 28, true);
                format!("  📁 {}", dir_display)
            } else {
                String::new()
            };
            let dir_style = Style::default().fg(if same_dir { same_dir_clr } else { dimmer });
            let mut line3_spans = vec![Span::styled(
                format!("created: {}", created_ago),
                Style::default().fg(dimmer),
            )];
            if !dir_part.is_empty() {
                line3_spans.extend(Self::highlight_spans(
                    &dir_part,
                    highlight_tokens,
                    dir_style,
                ));
            }
            rows.push(Line::from(line3_spans));
        }
        rows.truncate(max_rows);

        rows
    }

    fn render_session_item(
        &self,
        session: &SessionInfo,
        item: &SessionItemRender<'_>,
    ) -> ListItem<'static> {
        let batch_row_bg: Color = role_color(Role::SelectionBg);
        let in_batch_restore = self.crashed_session_ids.contains(&session.id);
        let is_selected = item.is_selected;
        let rows = self.render_session_item_lines(session, item);
        // Session titles and first prompts are user text: route the finished
        // rows through the shared bidi pipeline (after highlighting, so match
        // spans are already split) or RTL titles render letter-reversed in
        // the list, as they did in the window title and the session panel.
        let rows = crate::alphacode_render_core::prepare_rtl_lines(rows);
        let mut item = ListItem::new(rows);
        if in_batch_restore && !is_selected {
            item = item.style(Style::default().bg(batch_row_bg));
        }
        item
    }

    pub(super) fn render_session_search(&self, frame: &mut Frame, area: Rect) {
        let width = usize::from(area.width);
        let label = if width >= 12 { " Search " } else { " / " };
        let cursor = if self.search_active { "▎" } else { "" };
        let hint = if width >= 26 {
            if self.search_active {
                if self.search_query.trim().is_empty() {
                    "  Esc exit"
                } else {
                    "  Esc clear"
                }
            } else {
                "  / to search"
            }
        } else {
            ""
        };
        let query_width = width.saturating_sub(label.width() + cursor.width() + hint.width());
        let query = truncate_picker_text(&self.search_query, query_width, true);
        let accent = Style::default().fg(role_color(Role::Accent));
        let line = Line::from(vec![
            Span::styled(label, accent),
            Span::styled(query, Style::default().fg(role_color(Role::AiText)).bold()),
            Span::styled(cursor, accent),
            Span::styled(hint, Style::default().fg(role_color(Role::MutedText))),
        ]);
        frame.render_widget(Paragraph::new(line), area);
    }

    pub(super) fn render_session_list(&mut self, frame: &mut Frame, area: Rect) {
        let inner_height = usize::from(area.height.saturating_sub(2));
        let label_width = usize::from(area.width.saturating_sub(4));
        let max_item_rows = match inner_height {
            0..=5 => 1,
            6..=11 => 2,
            _ => 6,
        };
        let highlight_tokens = self.active_highlight_tokens();
        let now = chrono::Utc::now();
        let now_system = std::time::SystemTime::now();
        let server_color = role_color(Role::Accent);
        let dim = role_color(Role::MutedText);
        let spinner_frame = Self::running_spinner_frame();
        let spinner = crate::alphacode_tui_render::swarm_gallery::STRIP_SPINNER_FRAMES[spinner_frame
            % crate::alphacode_tui_render::swarm_gallery::STRIP_SPINNER_FRAMES.len()];
        let mut active_working_count = 0usize;
        let mut active_ready_count = 0usize;

        let items: Vec<ListItem> = if let Some(message) = self.loading_message.as_deref() {
            vec![
                ListItem::new(Line::from(vec![
                    Span::styled("  ... ", Style::default().fg(role_color(Role::Warning))),
                    Span::styled(
                        message.to_string(),
                        Style::default()
                            .fg(role_color(Role::AiText))
                            .add_modifier(Modifier::BOLD),
                    ),
                ])),
                ListItem::new(Line::from(vec![Span::styled(
                    "     Scanning for sessions...",
                    Style::default().fg(dim),
                )])),
            ]
        } else if self.items.is_empty()
            && self.search_query.trim().is_empty()
            && self.filter_mode == crate::alphacode_tui_session_picker::SessionFilterMode::Active
        {
            vec![
                ListItem::new(Line::from(vec![Span::styled(
                    "  No other active sessions",
                    Style::default()
                        .fg(role_color(Role::AiText))
                        .add_modifier(Modifier::BOLD),
                )])),
                ListItem::new(Line::from(vec![Span::styled(
                    if self.search_active {
                        "     Esc exit search  ·  Type to filter"
                    } else {
                        "     Press s to show all sessions  ·  Esc to close"
                    },
                    Style::default().fg(dim),
                )])),
            ]
        } else if self.items.is_empty() {
            let (title, hint) = if !self.search_query.trim().is_empty() {
                (
                    "No matching sessions",
                    "Try a different search, or clear it to see more sessions.",
                )
            } else if self.filter_mode != SessionFilterMode::All {
                (
                    "No sessions in this view",
                    "Press s to cycle filters and see more.",
                )
            } else {
                (
                    "No sessions found",
                    "Start a new chat and it will appear here.",
                )
            };
            vec![
                ListItem::new(Line::from(Span::styled(
                    format!("  {title}"),
                    Style::default()
                        .fg(role_color(Role::AiText))
                        .add_modifier(Modifier::BOLD),
                ))),
                ListItem::new(Line::from(Span::styled(
                    format!("  {hint}"),
                    Style::default().fg(role_color(Role::MutedText)),
                ))),
            ]
        } else {
            self.items
                .iter()
                .enumerate()
                .map(|(idx, item)| {
                    let is_selected = self.list_state.selected() == Some(idx);

                    match item {
                        PickerItem::ServerHeader {
                            name,
                            icon,
                            version,
                            session_count,
                        } => {
                            let line1 = Line::from(vec![
                                Span::styled(
                                    format!("{} ", icon),
                                    Style::default().fg(server_color),
                                ),
                                Span::styled(
                                    name.clone(),
                                    Style::default()
                                        .fg(server_color)
                                        .add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(
                                    format!("  {} · {} sessions", version, session_count),
                                    Style::default().fg(dim),
                                ),
                            ]);
                            ListItem::new(vec![line1])
                        }
                        PickerItem::OrphanHeader { session_count } => {
                            let line1 = Line::from(vec![
                                Span::styled("📦 ", Style::default().fg(dim)),
                                Span::styled(
                                    "Other sessions",
                                    Style::default().fg(dim).add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(
                                    format!("  {} sessions", session_count),
                                    Style::default().fg(dim),
                                ),
                            ]);
                            ListItem::new(vec![line1])
                        }
                        PickerItem::SavedHeader { session_count } => {
                            let saved_color: Color = role_color(Role::Warning);
                            let line1 = Line::from(vec![
                                Span::styled("📌 ", Style::default().fg(saved_color)),
                                Span::styled(
                                    "Saved",
                                    Style::default()
                                        .fg(saved_color)
                                        .add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(
                                    format!("  {}", session_count),
                                    Style::default().fg(dim),
                                ),
                            ]);
                            ListItem::new(vec![line1])
                        }
                        PickerItem::Session => self
                            .item_to_session
                            .get(idx)
                            .and_then(|session_idx| {
                                session_idx
                                    .and_then(|i| self.visible_sessions.get(i).copied())
                                    .and_then(|session_ref| self.session_by_ref(session_ref))
                            })
                            .map(|session| {
                                let presence = self.live_presence.get(&session.id);
                                if self.filter_mode
                                    == crate::alphacode_tui_session_picker::SessionFilterMode::Active
                                {
                                    if presence.is_some_and(|presence| presence.streaming) {
                                        active_working_count += 1;
                                    } else {
                                        active_ready_count += 1;
                                    }
                                }
                                self.render_session_item(
                                    session,
                                    &SessionItemRender {
                                        is_selected,
                                        spinner_frame,
                                        width: label_width,
                                        max_rows: max_item_rows,
                                        now: &now,
                                        now_system: &now_system,
                                        presence,
                                        highlight_tokens: &highlight_tokens,
                                    },
                                )
                            })
                            .unwrap_or_else(|| ListItem::new(Line::from(""))),
                    }
                })
                .collect()
        };

        let title_style = if self.focus == PaneFocus::Sessions {
            Style::default().fg(server_color).bold()
        } else {
            Style::default().fg(dim)
        };
        let title = if self.focus == PaneFocus::Sessions {
            " › Sessions "
        } else {
            " Sessions "
        };
        let mut title_parts = vec![Span::styled(title, title_style)];
        if self.loading_message.is_some() {
            title_parts.push(Span::styled(
                "· Loading ",
                Style::default().fg(role_color(Role::Warning)),
            ));
        } else if self.filter_mode == crate::alphacode_tui_session_picker::SessionFilterMode::Active
        {
            // The Active view breaks the count down into "still working" vs
            // "ready for input" so the user can triage at a glance. Counts are
            // derived while rendering the visible rows so search/debug filters
            // stay honest without a second traversal.
            title_parts.push(Span::styled(
                format!("· {} active ", active_working_count + active_ready_count),
                Style::default()
                    .fg(role_color(Role::MutedText))
                    .add_modifier(Modifier::BOLD),
            ));
            title_parts.push(Span::styled(
                format!("{}{} working", spinner, active_working_count),
                Style::default().fg(role_color(Role::Warning)),
            ));
            title_parts.push(Span::styled(
                " · ",
                Style::default().fg(role_color(Role::Dim)),
            ));
            title_parts.push(Span::styled(
                format!("●{} ready", active_ready_count),
                Style::default().fg(role_color(Role::Success)),
            ));
        } else {
            title_parts.push(Span::styled(
                format!("· {} ", self.visible_sessions.len()),
                Style::default()
                    .fg(role_color(Role::MutedText))
                    .add_modifier(Modifier::BOLD),
            ));
        }

        if self.filter_mode != SessionFilterMode::Active
            && let Some(filter_label) = self.filter_mode.label()
        {
            title_parts.push(Span::styled(
                format!("· {filter_label} "),
                Style::default().fg(role_color(Role::Warning)),
            ));
        }

        if self.hidden_test_count > 0 {
            title_parts.push(Span::styled(
                format!(" (+{} hidden)", self.hidden_test_count),
                Style::default().fg(role_color(Role::Dim)),
            ));
        }

        if self.selection_count() > 0 {
            title_parts.push(Span::styled(
                format!("  ✓ {} selected", self.selection_count()),
                Style::default().fg(role_color(Role::Success)),
            ));
        }

        title_parts.push(Span::styled(" ", Style::default()));

        let (enter, alternate) = match crate::config::config().keybindings.session_picker_enter {
            crate::config::SessionPickerResumeAction::CurrentTerminal => (
                if label_width < 38 {
                    "Enter resume"
                } else {
                    "Enter resume here"
                },
                "Ctrl+Enter new terminal",
            ),
            crate::config::SessionPickerResumeAction::NewTerminal => (
                if label_width < 38 {
                    "Enter new"
                } else {
                    "Enter new terminal"
                },
                "Ctrl+Enter resume here",
            ),
        };
        let preview = if label_width < 27 {
            if self.focus == PaneFocus::Sessions {
                "Tab preview"
            } else {
                "Tab list"
            }
        } else {
            if self.focus == PaneFocus::Sessions {
                "Tab preview"
            } else {
                "Tab sessions"
            }
        };
        let actions: &[&str] = if self.loading_message.is_some() {
            &["Esc cancel"]
        } else if self.search_active && self.visible_sessions.is_empty() {
            if self.search_query.trim().is_empty() {
                &["Esc exit search", "Type to filter"]
            } else {
                &["Esc clear", "Type to filter"]
            }
        } else if self.search_active {
            &[enter, "Esc clear", "↑↓ select"]
        } else if self.visible_sessions.is_empty() {
            &["/ search", "s filter", "q close"]
        } else if self.selected_live_claude_target().is_some() {
            &[
                enter,
                preview,
                "T take over",
                "Space select",
                alternate,
                "/ search",
                "q close",
                "Home/End jump",
            ]
        } else {
            &[
                preview,
                enter,
                "F2 rename",
                "x delete",
                "/ search",
                "s/S filter",
                "q close",
                "Space select",
                alternate,
                "d debug",
                "Home/End jump",
            ]
        };
        // Border titles are clipped by the widget. Fit complete action labels
        // inside the corners and keep the next usable key visible.
        let mut help = String::new();
        for action in actions {
            let gap = if help.is_empty() { " " } else { " · " };
            if help.width() + gap.width() + action.width() <= label_width {
                help.push_str(gap);
                help.push_str(action);
            }
        }
        if !help.is_empty() {
            help.push(' ');
        }
        // A manage prompt (delete confirm / rename editor / outcome notice)
        // replaces the key hints entirely so it cannot be clipped away by
        // them; it is the only thing the user must read right now.
        let help = match self.manage_footer_text() {
            Some(manage_text) => format!(
                " {} ",
                truncate_picker_text(&manage_text, label_width.saturating_sub(2), false)
            ),
            None => help,
        };

        let border_dim = role_color(Role::PanelBorderMuted);
        let border_focus = role_color(Role::PanelBorder);
        let border_color = if self.focus == PaneFocus::Sessions {
            border_focus
        } else {
            border_dim
        };

        // Measure total rendered rows and per-item heights so we can show a
        // native scrollbar when the list overflows. `List` renders each item at
        // its own line count (no wrapping), so summing item heights gives the
        // exact content height, and a prefix sum maps the scroll offset (first
        // visible item index) to a rendered-row offset for the scrollbar thumb.
        let item_heights: Vec<usize> = items.iter().map(|item| item.height().max(1)).collect();
        let total_item_rows: usize = item_heights.iter().sum();
        let show_scrollbar =
            super::super::ui::native_scrollbar_visible(true, total_item_rows, inner_height);

        let list = List::new(items)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .title(Line::from(title_parts))
                    .title_bottom(Line::from(Span::styled(
                        help,
                        Style::default().fg(role_color(Role::MutedText)),
                    )))
                    .border_style(Style::default().fg(border_color)),
            )
            .highlight_style(if self.onboarding_start_new_highlighted() {
                // Focus is on the onboarding "Start a new session" row; dim the
                // list selection so only one row reads as active.
                Style::default().fg(role_color(Role::MutedText))
            } else {
                Style::default().bg(role_color(Role::SelectionBg))
            })
            .highlight_symbol("› ")
            .highlight_spacing(HighlightSpacing::Always);

        frame.render_stateful_widget(list, area, &mut self.list_state);

        // Draw the scrollbar inside the right border, after the list has updated
        // its scroll offset for this frame. Translate the first-visible item index
        // to a rendered-row offset so the thumb tracks long, multi-line items.
        if show_scrollbar && area.width > 2 {
            let offset_item = self.list_state.offset().min(item_heights.len());
            let row_offset: usize = item_heights[..offset_item].iter().sum();
            let scrollbar_area = Rect {
                x: area.x + area.width.saturating_sub(1),
                y: area.y + 1,
                width: 1,
                height: area.height.saturating_sub(2),
            };
            super::super::ui::render_native_scrollbar(
                frame,
                scrollbar_area,
                row_offset,
                total_item_rows,
                inner_height,
                self.focus == PaneFocus::Sessions,
            );
        }
    }

    pub(super) fn render_crash_banner(&self, frame: &mut Frame, area: Rect) {
        let Some(info) = &self.crashed_sessions else {
            return;
        };

        let omitted = if info.omitted_crashed_count > 0 {
            format!(" · {} older skipped", info.omitted_crashed_count)
        } else {
            String::new()
        };
        let title = format!(
            " R restore shown group · {} relevant crashed session(s) detected{} ",
            info.session_ids.len(),
            omitted
        );
        let names = info.display_names.join(", ");
        let body = vec![
            Line::from(vec![
                Span::styled("💥 ", Style::default().fg(role_color(Role::Error))),
                Span::styled(
                    names,
                    Style::default()
                        .fg(role_color(Role::AiText))
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(vec![
                Span::styled("Press ", Style::default().fg(role_color(Role::MutedText))),
                Span::styled(
                    "R",
                    Style::default()
                        .fg(role_color(Role::Accent))
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" (or ", Style::default().fg(role_color(Role::MutedText))),
                Span::styled(
                    "B",
                    Style::default()
                        .fg(role_color(Role::Accent))
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    ") to restore only this guessed recent group.",
                    Style::default().fg(role_color(Role::MutedText)),
                ),
            ]),
        ];

        let block = Paragraph::new(body)
            .block(
                Block::default()
                    .title(Span::styled(
                        title,
                        Style::default()
                            .fg(role_color(Role::Error))
                            .add_modifier(Modifier::BOLD),
                    ))
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::default().fg(role_color(Role::Error))),
            )
            .wrap(Wrap { trim: false });
        frame.render_widget(block, area);
    }
}

#[cfg(test)]
mod truncation_tests {
    use super::truncate_picker_text;

    #[test]
    fn preserves_graphemes_and_fits_terminal_cells() {
        assert_eq!(
            truncate_picker_text("e\u{301}界界", 4, false),
            "e\u{301}界…"
        );
        assert_eq!(truncate_picker_text("界界e\u{301}", 4, true), "…界e\u{301}");
        assert_eq!(truncate_picker_text("abc", 0, false), "");
        for keep_end in [false, true] {
            assert_eq!(truncate_picker_text("👩‍💻界", 1, keep_end), "…");
        }
        assert_eq!(truncate_picker_text("👩‍💻界界", 5, false), "👩‍💻界…");
        assert_eq!(truncate_picker_text("界界👩‍💻", 5, true), "…界👩‍💻");
    }
}
