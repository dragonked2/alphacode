use super::*;
use ratatui::widgets::Wrap;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

fn truncate_picker_text(text: &str, max_width: usize, keep_end: bool) -> String {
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

        Some(Line::from(vec![
            Span::styled("     ", Style::default()),
            Span::styled(
                format!("reason: {}", reason_display),
                Style::default().fg(role_color(Role::Error)),
            ),
        ]))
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
    pub(super) fn active_highlight_tokens(&self) -> Vec<String> {
        super::loading::search_query_tokens(&self.search_query)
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

        let chars: Vec<char> = text.chars().collect();
        let lower: String = text.to_lowercase();
        // Map lowercased byte offsets back to char indices so multi-byte and
        // case-folding-width changes can't desync the mask.
        let lower_chars: Vec<char> = lower.chars().collect();

        let mut mask = vec![false; lower_chars.len()];
        let mut any = false;
        for token in tokens {
            if token.is_empty() || token.chars().count() > lower_chars.len() {
                continue;
            }
            let needle: Vec<char> = token.chars().collect();
            let needle_len = needle.len();
            let mut i = 0;
            while i + needle_len <= lower_chars.len() {
                if lower_chars[i..i + needle_len] == needle[..] {
                    for slot in mask.iter_mut().skip(i).take(needle_len) {
                        *slot = true;
                    }
                    any = true;
                    i += needle_len;
                } else {
                    i += 1;
                }
            }
        }

        if !any {
            return vec![Span::styled(text.to_string(), base)];
        }

        // The lowercase char count can differ from the original char count when
        // case folding changes length (rare); fall back to no highlight rather
        // than risk a slice mismatch.
        if mask.len() != chars.len() {
            return vec![Span::styled(text.to_string(), base)];
        }

        let highlight = base
            .fg(role_color(Role::Accent))
            .add_modifier(Modifier::BOLD);
        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut idx = 0;
        while idx < chars.len() {
            let hot = mask[idx];
            let start = idx;
            while idx < chars.len() && mask[idx] == hot {
                idx += 1;
            }
            let segment: String = chars[start..idx].iter().collect();
            spans.push(Span::styled(segment, if hot { highlight } else { base }));
        }
        spans
    }

    fn primary_title_display(session: &SessionInfo) -> String {
        let title = session.title.trim();
        let short_name = session.short_name.trim();
        let primary = if title.is_empty() { short_name } else { title };
        truncate_picker_text(primary, 54, false)
    }

    #[cfg(test)]
    #[allow(dead_code)] // test-only helper, kept for parity with sibling for_test accessors
    pub(super) fn render_session_item_lines(
        &self,
        session: &SessionInfo,
        is_selected: bool,
    ) -> Vec<Line<'static>> {
        self.render_session_item_lines_at_frame(session, is_selected, Self::running_spinner_frame())
    }

    pub(super) fn render_session_item_lines_at_frame(
        &self,
        session: &SessionInfo,
        is_selected: bool,
        spinner_frame: usize,
    ) -> Vec<Line<'static>> {
        let dim = role_color(Role::MutedText);
        let dimmer = role_color(Role::Dim);
        let user_clr = role_color(Role::User);
        let accent = role_color(Role::Accent);
        let batch_restore = role_color(Role::Error);

        let created_ago = format_time_ago(session.created_at);
        let in_batch_restore = self.crashed_session_ids.contains(&session.id);
        let is_marked = self.selected_session_ids.contains(&session.id);
        let same_dir = self.session_in_current_dir(session);
        let same_dir_clr = role_color(Role::Success);
        let highlight_tokens = self.active_highlight_tokens();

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
        let selection_marker = if is_marked { "● " } else { "○ " };
        let selection_style = if is_marked {
            Style::default()
                .fg(role_color(Role::Success))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(role_color(Role::MutedText))
        };

        let time_ago = format_time_ago(session.last_message_time);
        // Live presence (a running process owns this session) takes precedence
        // over the persisted snapshot status: it distinguishes sessions still
        // working on a response from ones ready for input, which the stored
        // `SessionStatus::Active` alone cannot.
        let is_current = self.session_is_current(session);
        let live_badge = if self.session_is_live(session) {
            if session.source == SessionSource::ClaudeCode {
                Some(("●", role_color(Role::Info), "live Claude".to_string()))
            } else if self.session_is_streaming(session) {
                let label = match self.session_streaming_duration(session) {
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

        let primary_title = Self::primary_title_display(session);
        let mut line1_spans = vec![
            Span::styled(selection_marker, selection_style),
            Span::styled(
                format!("{} ", session.icon),
                Style::default().fg(role_color(Role::Accent)),
            ),
        ];
        line1_spans.extend(Self::highlight_spans(
            &primary_title,
            &highlight_tokens,
            name_style,
        ));
        line1_spans.extend([
            Span::styled(
                canary_marker,
                Style::default().fg(role_color(Role::Warning)),
            ),
            Span::styled(
                debug_marker,
                Style::default().fg(role_color(Role::MutedText)),
            ),
            Span::styled(saved_marker, Style::default().fg(role_color(Role::Accent))),
            Span::styled(
                format!(" {}", status_icon),
                Style::default().fg(status_color),
            ),
            Span::styled(format!("  {}", time_label), Style::default().fg(dim)),
        ]);
        if let Some(ref label) = session.save_label {
            let label_style = Style::default().fg(role_color(Role::Accent));
            line1_spans.push(Span::styled("  \"".to_string(), label_style));
            line1_spans.extend(Self::highlight_spans(label, &highlight_tokens, label_style));
            line1_spans.push(Span::styled("\"".to_string(), label_style));
        }
        if let Some(source_badge) = session.source.badge() {
            line1_spans.push(Span::styled(
                format!("  {}", source_badge),
                Style::default()
                    .fg(role_color(Role::Accent))
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if in_batch_restore {
            line1_spans.push(Span::styled(
                "  [BATCH]",
                Style::default()
                    .fg(batch_restore)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if is_current {
            line1_spans.push(Span::styled(
                "  ◀ current",
                Style::default()
                    .fg(role_color(Role::Accent))
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if same_dir {
            line1_spans.push(Span::styled(
                "  ▸ here",
                Style::default()
                    .fg(same_dir_clr)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        let line1 = Line::from(line1_spans);

        let tokens_display = Self::format_estimated_tokens(session.estimated_tokens);
        let line2 = if session.message_count > 0
            && session.user_message_count == 0
            && session.assistant_message_count == 0
        {
            Line::from(vec![
                Span::styled("     ", Style::default()),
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
                Span::styled("     ", Style::default()),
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

        let dir_part = if let Some(ref dir) = session.working_dir {
            let dir_display = truncate_picker_text(dir, 28, true);
            format!("  📁 {}", dir_display)
        } else {
            String::new()
        };
        let dir_style = Style::default().fg(if same_dir { same_dir_clr } else { dimmer });
        let mut line3_spans = vec![
            Span::styled("     ", Style::default()),
            Span::styled(
                format!("created: {}", created_ago),
                Style::default().fg(dimmer),
            ),
        ];
        if !dir_part.is_empty() {
            line3_spans.extend(Self::highlight_spans(
                &dir_part,
                &highlight_tokens,
                dir_style,
            ));
        }
        let line3 = Line::from(line3_spans);

        let mut rows = vec![line1, line2];
        if let Some(prompt) = session.first_user_prompt.as_deref().map(str::trim)
            && !prompt.is_empty()
        {
            let prompt = prompt.replace('\n', " ");
            let prompt_display = truncate_picker_text(&prompt, 72, false);
            let mut prompt_spans = vec![
                Span::styled("     ", Style::default()),
                Span::styled("prompt: ", Style::default().fg(dimmer)),
            ];
            prompt_spans.extend(Self::highlight_spans(
                &prompt_display,
                &highlight_tokens,
                Style::default().fg(role_color(Role::AiText)),
            ));
            rows.push(Line::from(prompt_spans));
        }
        rows.push(line3);
        if let Some(reason_line) = Self::crash_reason_line(session) {
            rows.push(reason_line);
        }
        rows.push(Line::from(""));

        rows
    }

    fn render_session_item(
        &self,
        session: &SessionInfo,
        is_selected: bool,
        spinner_frame: usize,
        max_rows: usize,
    ) -> ListItem<'static> {
        let batch_row_bg: Color = role_color(Role::SelectionBg);
        let in_batch_restore = self.crashed_session_ids.contains(&session.id);
        let mut rows = self.render_session_item_lines_at_frame(session, is_selected, spinner_frame);
        rows.truncate(max_rows);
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
                "  Esc clear"
            } else {
                "  / edit"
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
        let max_item_rows = match inner_height {
            0..=5 => 1,
            6..=11 => 2,
            _ => usize::MAX,
        };
        let server_color = role_color(Role::Accent);
        let dim = role_color(Role::MutedText);
        let spinner_frame = Self::running_spinner_frame();
        let spinner = crate::alphacode_tui_render::swarm_gallery::STRIP_SPINNER_FRAMES[spinner_frame
            % crate::alphacode_tui_render::swarm_gallery::STRIP_SPINNER_FRAMES.len()];

        let items: Vec<ListItem> = if let Some(message) = self.loading_message.as_deref() {
            vec![
                ListItem::new(Line::from(vec![
                    Span::styled("  ⏳ ", Style::default().fg(role_color(Role::Warning))),
                    Span::styled(
                        message.to_string(),
                        Style::default()
                            .fg(role_color(Role::AiText))
                            .add_modifier(Modifier::BOLD),
                    ),
                ])),
                ListItem::new(Line::from(vec![Span::styled(
                    "     Scanning local, imported, and running sessions…",
                    Style::default().fg(dim),
                )])),
            ]
        } else if self.items.is_empty()
            && self.search_query.is_empty()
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
                    "     s cycles to all sessions · Esc closes",
                    Style::default().fg(dim),
                )])),
            ]
        } else if self.items.is_empty() {
            let (title, hint) = if !self.search_query.is_empty() {
                (
                    "No matching sessions",
                    "Edit or clear the search to see more.",
                )
            } else if self.filter_mode != SessionFilterMode::All {
                ("No sessions in this view", "Press s to change filters.")
            } else {
                ("No sessions found", "Start a session to see it here.")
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
                                self.render_session_item(
                                    session,
                                    is_selected,
                                    spinner_frame,
                                    max_item_rows,
                                )
                            })
                            .unwrap_or_else(|| ListItem::new(Line::from(""))),
                    }
                })
                .collect()
        };

        let mut title_parts: Vec<Span> = Vec::new();
        if self.loading_message.is_some() {
            title_parts.push(Span::styled(
                " loading sessions ",
                Style::default()
                    .fg(role_color(Role::Warning))
                    .add_modifier(Modifier::BOLD),
            ));
        } else if self.filter_mode == crate::alphacode_tui_session_picker::SessionFilterMode::Active
        {
            // The Active view breaks the count down into "still working" vs
            // "ready for input" so the user can triage at a glance. Counts are
            // derived from the visible rows so search/debug filters stay honest.
            let (working, ready) =
                self.visible_session_iter()
                    .fold((0usize, 0usize), |(working, ready), session| {
                        if self.session_is_streaming(session) {
                            (working + 1, ready)
                        } else {
                            (working, ready + 1)
                        }
                    });
            title_parts.push(Span::styled(
                format!(" {} active ", working + ready),
                Style::default()
                    .fg(role_color(Role::MutedText))
                    .add_modifier(Modifier::BOLD),
            ));
            title_parts.push(Span::styled(
                format!("{}{} working", spinner, working),
                Style::default().fg(role_color(Role::Warning)),
            ));
            title_parts.push(Span::styled(
                " · ",
                Style::default().fg(role_color(Role::Dim)),
            ));
            title_parts.push(Span::styled(
                format!("●{} ready", ready),
                Style::default().fg(role_color(Role::Success)),
            ));
        } else {
            title_parts.push(Span::styled(
                format!(" {} ", self.visible_sessions.len()),
                Style::default()
                    .fg(role_color(Role::MutedText))
                    .add_modifier(Modifier::BOLD),
            ));
            title_parts.push(Span::styled(
                "sessions",
                Style::default().fg(role_color(Role::MutedText)),
            ));
        }

        let filter_label = self.filter_mode.label().unwrap_or("all");
        title_parts.push(Span::styled(
            format!("  {}", filter_label),
            Style::default().fg(role_color(Role::Warning)),
        ));
        title_parts.push(Span::styled(
            " (s/S filter)",
            Style::default().fg(role_color(Role::Dim)),
        ));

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
            crate::config::SessionPickerResumeAction::CurrentTerminal => {
                ("Enter resume here", "Ctrl+Enter new terminal")
            }
            crate::config::SessionPickerResumeAction::NewTerminal => {
                ("Enter new terminal", "Ctrl+Enter resume here")
            }
        };
        let actions: &[&str] = if self.loading_message.is_some() {
            &["Esc cancel"]
        } else if self.search_active && self.visible_sessions.is_empty() {
            &["Esc clear", "Type to filter"]
        } else if self.search_active {
            &[enter, "Esc clear", "↑↓ select"]
        } else if self.visible_sessions.is_empty() {
            &["/ search", "s filter", "q close"]
        } else if self.selected_live_claude_target().is_some() {
            &[enter, "T take over", "/ search", "Tab preview", "q close"]
        } else {
            &[
                enter,
                "/ search",
                "Tab preview",
                "q close",
                "Space select",
                alternate,
                "d debug",
            ]
        };
        // Border titles are clipped by the widget. Fit complete action labels
        // inside the corners and keep the next usable key visible.
        let width = usize::from(area.width.saturating_sub(4));
        let mut help = String::new();
        for action in actions {
            let gap = if help.is_empty() { " " } else { " · " };
            if help.width() + gap.width() + action.width() < width {
                help.push_str(gap);
                help.push_str(action);
            }
        }
        if !help.is_empty() {
            help.push(' ');
        }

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
                Style::default()
                    .bg(role_color(Role::SelectionBg))
                    .fg(role_color(Role::AiText))
                    .add_modifier(Modifier::BOLD)
            })
            .highlight_symbol("▸ ");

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
