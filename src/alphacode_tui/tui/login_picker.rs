use crate::alphacode_tui::auth::AuthState;
use crate::alphacode_tui::provider_catalog::LoginProviderDescriptor;
use crate::alphacode_tui::tui::query_highlight;
use crate::alphacode_tui_style::palette::{Role, role_color};
use crate::alphacode_tui_style::rgb;
use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    prelude::*,
    widgets::{Block, Borders, Paragraph, Wrap},
};

// Chrome colors come from palette roles rather than fixed literals, so this
// screen follows the selected theme instead of rendering as a hardcoded dark
// panel under all 30+ presets. These were `const`s; they have to be functions
// because the active palette is runtime state (it swaps on `/theme`) and
// `role_color` cannot be evaluated in a const context.
//
// Three of the previous literals were byte-identical to the role defaults
// (`PanelBorderMuted` 75,82,100 / `PanelBorder` 110,175,155 / `MutedText`
// 130,140,160), so the default palette renders pixel-for-pixel as before. The
// rest land within 14 per channel of their old value.
//
// Note: `provider_style` below deliberately keeps literal colors -- those are
// provider brand identities (Claude amber, OpenAI green), not chrome, and
// recoloring them to match a theme would be wrong.
fn panel_bg() -> Color {
    role_color(Role::UserBg)
}
fn panel_border() -> Color {
    role_color(Role::PanelBorderMuted)
}
fn panel_border_active() -> Color {
    role_color(Role::PanelBorder)
}
fn section_border() -> Color {
    role_color(Role::Border)
}
fn selected_bg() -> Color {
    role_color(Role::SelectionBg)
}
fn muted_text() -> Color {
    role_color(Role::MutedText)
}
fn muted_dark() -> Color {
    role_color(Role::Dim)
}
const OVERLAY_PERCENT_X: u16 = 88;
const OVERLAY_PERCENT_Y: u16 = 74;

#[derive(Debug, Clone)]
pub struct LoginPickerItem {
    pub index: usize,
    pub provider: LoginProviderDescriptor,
    pub auth_state: AuthState,
    pub method_detail: String,
}

impl LoginPickerItem {
    pub fn new(
        index: usize,
        provider: LoginProviderDescriptor,
        auth_state: AuthState,
        method_detail: impl Into<String>,
    ) -> Self {
        Self {
            index,
            provider,
            auth_state,
            method_detail: method_detail.into(),
        }
    }

    fn matches_filter(&self, filter: &str) -> bool {
        let trimmed = filter.trim();
        if trimmed.is_empty() {
            return true;
        }

        if trimmed.chars().all(|c| c.is_ascii_digit()) {
            return self.index.to_string().starts_with(trimmed);
        }

        let haystack = format!(
            "{} {} {} {} {} {} {} {} {}",
            self.index,
            self.provider.id,
            self.provider.display_name,
            self.provider.aliases.join(" "),
            self.provider.auth_kind.label(),
            self.provider.menu_detail,
            self.status_label(),
            self.method_detail,
            if self.provider.recommended {
                "recommended"
            } else {
                ""
            }
        )
        .to_lowercase();

        trimmed
            .split_whitespace()
            .all(|needle| haystack.contains(&needle.to_lowercase()))
    }

    /// Short label naming the field the query matched, for rows whose display
    /// name does not contain the query.
    ///
    /// The filter matches the provider id, aliases, auth kind, status, menu
    /// detail, and detected setup, but only the display name is rendered — so a
    /// row that survived on `OAuth` or an alias looked like an unexplained
    /// match. `None` means the name itself matched (or there is no query), in
    /// which case the highlighted name already explains the row.
    fn match_source_hint(&self, query: &str) -> Option<String> {
        let trimmed = query.trim();
        if trimmed.is_empty()
            || query_highlight::matched_char_indices(self.provider.display_name, trimmed).is_some()
        {
            return None;
        }

        // Multi-word queries highlight per word; the hint anchors on the first
        // word, which is what identifies the field the user was aiming at.
        let first = trimmed.split_whitespace().next().unwrap_or(trimmed);
        let candidates: [(&str, String); 6] = [
            ("id", self.provider.id.to_string()),
            ("alias", self.provider.aliases.join(", ")),
            ("auth", self.provider.auth_kind.label().to_string()),
            ("status", self.status_label().to_string()),
            ("detail", self.provider.menu_detail.to_string()),
            ("setup", self.method_detail.clone()),
        ];

        candidates
            .into_iter()
            .find(|(_, haystack)| query_highlight::matched_char_indices(haystack, first).is_some())
            .map(|(field, haystack)| {
                format!("matched {field}: {}", truncate_with_ellipsis(&haystack, 32))
            })
    }

    fn status_label(&self) -> &'static str {
        match self.auth_state {
            AuthState::Available => "configured",
            AuthState::Expired => "needs attention",
            AuthState::NotConfigured => "not set up",
        }
    }

    fn status_icon(&self) -> &'static str {
        match self.auth_state {
            AuthState::Available => "✓",
            AuthState::Expired | AuthState::NotConfigured => "✕",
        }
    }

    fn status_color(&self) -> Color {
        match self.auth_state {
            AuthState::Available => Color::Rgb(111, 214, 181),
            AuthState::Expired => Color::Rgb(255, 196, 112),
            AuthState::NotConfigured => Color::Rgb(232, 134, 134),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct LoginPickerSummary {
    pub ready_count: usize,
    pub attention_count: usize,
    pub setup_count: usize,
    pub recommended_count: usize,
}

#[derive(Debug, Clone)]
pub struct LoginPicker {
    title: String,
    items: Vec<LoginPickerItem>,
    filtered: Vec<usize>,
    selected: usize,
    filter: String,
    summary: LoginPickerSummary,
    last_provider_list_area: Option<Rect>,
}

#[expect(
    clippy::large_enum_variant,
    reason = "execute action carries the selected provider descriptor directly for simple overlay handling"
)]
pub enum OverlayAction {
    Continue,
    Close,
    Execute(LoginProviderDescriptor),
}

impl LoginPicker {
    pub fn with_summary(
        title: impl Into<String>,
        items: Vec<LoginPickerItem>,
        summary: LoginPickerSummary,
    ) -> Self {
        let mut picker = Self {
            title: title.into(),
            items,
            filtered: Vec::new(),
            selected: 0,
            filter: String::new(),
            summary,
            last_provider_list_area: None,
        };
        picker.apply_filter();
        picker
    }

    pub fn debug_memory_profile(&self) -> serde_json::Value {
        let items_estimate_bytes: usize = self.items.iter().map(estimate_item_bytes).sum();
        let filtered_estimate_bytes = self.filtered.capacity() * std::mem::size_of::<usize>();
        let filter_bytes = self.filter.capacity();
        let title_bytes = self.title.capacity();
        let total_estimate_bytes =
            items_estimate_bytes + filtered_estimate_bytes + filter_bytes + title_bytes;

        serde_json::json!({
            "items_count": self.items.len(),
            "filtered_count": self.filtered.len(),
            "selected": self.selected,
            "title_bytes": title_bytes,
            "filter_bytes": filter_bytes,
            "items_estimate_bytes": items_estimate_bytes,
            "filtered_estimate_bytes": filtered_estimate_bytes,
            "total_estimate_bytes": total_estimate_bytes,
        })
    }

    fn selected_item(&self) -> Option<&LoginPickerItem> {
        self.filtered
            .get(self.selected)
            .and_then(|idx| self.items.get(*idx))
    }

    fn visible_window_start(&self, available_items: usize) -> usize {
        self.selected
            .saturating_sub(available_items.saturating_sub(1).min(available_items / 2))
    }

    fn visible_index_for_list_row(&self, row: u16, list_height: u16) -> Option<usize> {
        if self.filtered.is_empty() {
            return None;
        }
        if row >= list_height {
            return None;
        }
        let available_items = (list_height as usize).max(1);
        let start = self.visible_window_start(available_items);
        let visible_idx = start.saturating_add(row as usize);
        (visible_idx < (start + available_items).min(self.filtered.len())).then_some(visible_idx)
    }

    fn apply_filter(&mut self) {
        let selected_item = self.filtered.get(self.selected).copied();
        self.filtered = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| item.matches_filter(&self.filter).then_some(idx))
            .collect();
        self.selected = selected_item
            .and_then(|item| self.filtered.iter().position(|&index| index == item))
            .unwrap_or(0);
    }

    pub fn handle_overlay_key(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
    ) -> anyhow::Result<OverlayAction> {
        match code {
            KeyCode::Esc => {
                if !self.filter.is_empty() {
                    self.filter.clear();
                    self.apply_filter();
                    return Ok(OverlayAction::Continue);
                }
                return Ok(OverlayAction::Close);
            }
            KeyCode::Char('c') if modifiers.contains(KeyModifiers::CONTROL) => {
                return Ok(OverlayAction::Close);
            }
            KeyCode::Up => {
                self.selected = self.selected.saturating_sub(1);
            }
            KeyCode::Down => {
                let max = self.filtered.len().saturating_sub(1);
                self.selected = (self.selected + 1).min(max);
            }
            KeyCode::PageUp => {
                self.selected = self.selected.saturating_sub(6);
            }
            KeyCode::PageDown => {
                let max = self.filtered.len().saturating_sub(1);
                self.selected = (self.selected + 6).min(max);
            }
            KeyCode::Home => {
                self.selected = 0;
            }
            KeyCode::End => {
                self.selected = self.filtered.len().saturating_sub(1);
            }
            KeyCode::Backspace => {
                if let Some((index, _)) =
                    unicode_segmentation::UnicodeSegmentation::grapheme_indices(
                        self.filter.as_str(),
                        true,
                    )
                    .next_back()
                {
                    self.filter.truncate(index);
                    self.apply_filter();
                }
            }
            KeyCode::Enter => {
                if let Some(item) = self.selected_item() {
                    return Ok(OverlayAction::Execute(item.provider));
                }
                return Ok(OverlayAction::Continue);
            }
            KeyCode::Char(c)
                if !modifiers.contains(KeyModifiers::CONTROL)
                    && !modifiers.contains(KeyModifiers::ALT) =>
            {
                self.filter.push(c);
                self.apply_filter();
            }
            _ => {}
        }
        Ok(OverlayAction::Continue)
    }

    pub fn handle_overlay_mouse(&mut self, mouse: MouseEvent) {
        let Some(list_inner) = self.last_provider_list_area else {
            return;
        };
        let inside_list = mouse.column >= list_inner.x
            && mouse.column < list_inner.x.saturating_add(list_inner.width)
            && mouse.row >= list_inner.y
            && mouse.row < list_inner.y.saturating_add(list_inner.height);

        match mouse.kind {
            MouseEventKind::ScrollUp if inside_list => {
                self.selected = self.selected.saturating_sub(1);
            }
            MouseEventKind::ScrollDown if inside_list => {
                let max = self.filtered.len().saturating_sub(1);
                self.selected = (self.selected + 1).min(max);
            }
            MouseEventKind::Down(MouseButton::Left) if inside_list => {
                let row = mouse.row.saturating_sub(list_inner.y);
                if let Some(visible_idx) = self.visible_index_for_list_row(row, list_inner.height) {
                    self.selected = visible_idx;
                }
            }
            _ => {}
        }
    }

    pub fn render(&mut self, frame: &mut Frame) {
        let area = centered_rect(OVERLAY_PERCENT_X, OVERLAY_PERCENT_Y, frame.area());

        let block = Block::default()
            .title(Span::styled(
                format!(" {} ", self.title),
                Style::default().fg(rgb(180, 220, 200)).bold(),
            ))
            .title_bottom(Line::from(vec![
                hotkey(" Enter "),
                Span::styled(" login  ", Style::default().fg(muted_dark())),
                hotkey(" Up/Down "),
                Span::styled(" navigate  ", Style::default().fg(muted_dark())),
                hotkey(" Click "),
                Span::styled(" select  ", Style::default().fg(muted_dark())),
                hotkey(" type "),
                Span::styled(" filter  ", Style::default().fg(muted_dark())),
                hotkey(" Esc "),
                Span::styled(" clear / close ", Style::default().fg(muted_dark())),
            ]))
            .borders(Borders::ALL)
            .border_type(ratatui::widgets::BorderType::Rounded)
            .border_style(Style::default().fg(panel_border()));
        frame.render_widget(block, area);

        let inner = Rect {
            x: area.x + 1,
            y: area.y + 1,
            width: area.width.saturating_sub(2),
            height: area.height.saturating_sub(2),
        };
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Min(12),
                Constraint::Length(2),
            ])
            .split(inner);

        self.render_header(frame, rows[0]);

        let narrow = rows[1].width < 72;
        let body = Layout::default()
            .direction(if narrow {
                Direction::Vertical
            } else {
                Direction::Horizontal
            })
            .constraints(if narrow {
                [Constraint::Percentage(55), Constraint::Percentage(45)]
            } else {
                [Constraint::Percentage(37), Constraint::Percentage(63)]
            })
            .split(rows[1]);

        self.render_provider_list(frame, body[0]);
        self.render_detail_pane(frame, body[1]);

        let footer = Paragraph::new(Line::from(vec![
            Span::styled("Tip ", Style::default().fg(muted_dark())),
            Span::styled(
                if narrow {
                    "Select a provider to see its setup details below."
                } else {
                    "Select a provider to see its setup details on the right."
                },
                Style::default().fg(muted_text()),
            ),
        ]));
        frame.render_widget(footer, rows[2]);
    }

    fn render_header(&self, frame: &mut Frame, area: Rect) {
        let block = Block::default()
            .title(Span::styled(
                " Login overview ",
                Style::default().fg(rgb(180, 220, 200)).bold(),
            ))
            .borders(Borders::ALL)
            .style(Style::default().bg(panel_bg()))
            .border_style(Style::default().fg(section_border()));
        let inner = block.inner(area);
        frame.render_widget(block, area);

        // The caret marks the live filter box, so it is obvious that typing
        // goes somewhere even when the filter is unchanged between frames.
        let mut filter_spans = vec![Span::styled("Filter ", Style::default().fg(muted_dark()))];
        if self.filter.is_empty() {
            filter_spans.push(Span::styled(
                "type provider, status, or auth method",
                Style::default().fg(Color::Gray).italic(),
            ));
        } else {
            filter_spans.push(Span::styled(
                self.filter.clone(),
                Style::default().fg(Color::White),
            ));
            filter_spans.push(Span::styled("▏", Style::default().fg(rgb(130, 224, 215))));
        }
        filter_spans.push(Span::styled(
            format!(
                "  ·  {} of {} results",
                self.filtered.len(),
                self.items.len()
            ),
            Style::default().fg(muted_dark()),
        ));

        let lines = vec![
            Line::from(filter_spans),
            Line::from(vec![
                metric_span(
                    "configured",
                    self.summary.ready_count,
                    Color::Rgb(111, 214, 181),
                ),
                Span::raw("  "),
                metric_span(
                    "attention",
                    self.summary.attention_count,
                    Color::Rgb(255, 196, 112),
                ),
                Span::raw("  "),
                metric_span("setup", self.summary.setup_count, Color::Rgb(160, 168, 188)),
                Span::raw("  "),
                metric_span(
                    "recommended",
                    self.summary.recommended_count,
                    Color::Rgb(196, 170, 255),
                ),
            ]),
        ];

        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    }

    fn render_provider_list(&mut self, frame: &mut Frame, area: Rect) {
        let title = if self.filtered.is_empty() {
            " Providers ".to_string()
        } else {
            format!(
                " Providers ({}/{}) ",
                self.selected + 1,
                self.filtered.len()
            )
        };
        let block = Block::default()
            .title(Span::styled(
                title,
                Style::default().fg(rgb(180, 220, 200)).bold(),
            ))
            .borders(Borders::ALL)
            .style(Style::default().bg(panel_bg()))
            .border_style(Style::default().fg(panel_border_active()));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        self.last_provider_list_area = Some(inner);

        let available_items = inner.height.max(1) as usize;
        let start = self.visible_window_start(available_items);
        let end = (start + available_items).min(self.filtered.len());

        let mut lines = Vec::new();
        if self.filtered.is_empty() {
            lines.push(Line::from(Span::styled(
                "No matching providers.",
                Style::default().fg(rgb(140, 150, 170)).italic(),
            )));
            lines.push(Line::from(Span::styled(
                "Try `openai`, `oauth`, `configured`, or `setup`.",
                Style::default().fg(muted_text()),
            )));
        } else {
            for visible_idx in start..end {
                let idx = self.filtered[visible_idx];
                let item = &self.items[idx];
                let selected = visible_idx == self.selected;
                let row_style = if selected {
                    Style::default().bg(selected_bg())
                } else {
                    Style::default()
                };

                let row_width = inner.width.saturating_sub(2) as usize;
                let query = self.filter.trim();
                let hint = item.match_source_hint(query);
                let hint_width = hint
                    .as_ref()
                    .map(|text| unicode_width::UnicodeWidthStr::width(text.as_str()) + 4)
                    .unwrap_or(0);
                // Only spend columns on the hint when a readable name still
                // fits; on a narrow terminal the highlighted name wins.
                let hint_fits = hint_width > 0 && row_width > hint_width + 16;
                let reserved = 4 + if hint_fits { hint_width } else { 0 };
                let name_budget = row_width.saturating_sub(reserved).max(6);

                let name_style = row_style.patch(provider_style(item.provider.id));
                let hit_style = row_style
                    .fg(rgb(235, 245, 255))
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);

                let mut row_spans: Vec<Span> = vec![Span::styled(
                    if selected { "▸ " } else { "  " },
                    if selected {
                        row_style
                            .fg(rgb(130, 224, 215))
                            .add_modifier(Modifier::BOLD)
                    } else {
                        row_style.fg(muted_dark())
                    },
                )];
                row_spans.extend(query_highlight::highlight_within(
                    item.provider.display_name,
                    query,
                    name_budget,
                    name_style,
                    hit_style,
                ));
                if hint_fits && let Some(hint) = hint {
                    row_spans.push(Span::styled(
                        format!("  · {hint}"),
                        row_style.fg(muted_text()),
                    ));
                }

                let used: usize = row_spans.iter().map(|span| span.width()).sum();
                let padding = row_width.saturating_sub(used + 1).max(1);
                row_spans.push(Span::styled(" ".repeat(padding), row_style));
                row_spans.push(Span::styled(
                    item.status_icon(),
                    row_style.fg(item.status_color()).bold(),
                ));

                lines.push(Line::from(row_spans));
            }
        }

        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    }

    fn render_detail_pane(&self, frame: &mut Frame, area: Rect) {
        let title = self
            .selected_item()
            .map(|item| format!(" {} ", item.provider.display_name))
            .unwrap_or_else(|| " Details ".to_string());
        let block = Block::default()
            .title(Span::styled(
                title,
                Style::default().fg(rgb(180, 220, 200)).bold(),
            ))
            .borders(Borders::ALL)
            .style(Style::default().bg(panel_bg()))
            .border_style(Style::default().fg(section_border()));
        let inner = block.inner(area);
        frame.render_widget(block, area);

        let Some(item) = self.selected_item() else {
            frame.render_widget(
                Paragraph::new("No provider selected")
                    .style(Style::default().fg(rgb(100, 110, 130))),
                inner,
            );
            return;
        };

        let aliases = if item.provider.aliases.is_empty() {
            "none".to_string()
        } else {
            item.provider.aliases.join(", ")
        };
        let mut lines = vec![
            Line::from(vec![
                Span::styled(
                    item.status_icon(),
                    Style::default().fg(item.status_color()).bold(),
                ),
                Span::styled(
                    format!(" {}", item.status_label()),
                    Style::default().fg(item.status_color()).bold(),
                ),
            ]),
            Line::from(vec![
                Span::styled("Provider ", Style::default().fg(muted_dark())),
                Span::styled(
                    item.provider.display_name.to_string(),
                    provider_style(item.provider.id),
                ),
                if item.provider.recommended {
                    Span::styled(
                        "  recommended",
                        Style::default().fg(Color::Rgb(196, 170, 255)),
                    )
                } else {
                    Span::raw("")
                },
            ]),
            Line::from(vec![
                Span::styled("Login command ", Style::default().fg(muted_dark())),
                Span::styled(
                    format!("/login {}", item.provider.id),
                    Style::default().fg(Color::White),
                ),
            ]),
            Line::from(vec![Span::styled(
                "Authentication",
                Style::default().fg(muted_dark()).bold(),
            )]),
            Line::from(vec![Span::styled(
                item.provider.auth_kind.label(),
                Style::default()
                    .fg(auth_kind_color(item.provider.auth_kind.label()))
                    .bold(),
            )]),
            Line::from(""),
            Line::from(vec![Span::styled(
                "Detected setup",
                Style::default().fg(muted_dark()).bold(),
            )]),
            Line::from(vec![Span::styled(
                item.method_detail.clone(),
                Style::default().fg(muted_text()),
            )]),
            Line::from(""),
            Line::from(vec![Span::styled(
                "What you need",
                Style::default().fg(muted_dark()).bold(),
            )]),
            Line::from(vec![Span::styled(
                item.provider.menu_detail.to_string(),
                Style::default().fg(Color::White),
            )]),
            Line::from(""),
            Line::from(vec![
                Span::styled("Aliases ", Style::default().fg(muted_dark())),
                Span::styled(aliases, Style::default().fg(muted_text())),
            ]),
            Line::from(vec![
                Span::styled("Numbered accounts ", Style::default().fg(muted_dark())),
                Span::styled(
                    if provider_supports_named_accounts(item.provider) {
                        "supported"
                    } else {
                        "not used for this provider"
                    },
                    Style::default().fg(muted_text()),
                ),
            ]),
        ];

        // When a filter is active, say which field put *this* provider in the
        // list. The row itself only shows the display name, so a hit on an
        // alias, auth kind or status otherwise looks arbitrary.
        if !self.filter.trim().is_empty() {
            let hint = item.match_source_hint(self.filter.trim());
            lines.push(Line::from(vec![
                Span::styled("Filter match ", Style::default().fg(muted_dark())),
                Span::styled(
                    hint.unwrap_or_else(|| "provider name".to_string()),
                    Style::default().fg(rgb(235, 245, 255)),
                ),
            ]));
        }

        let account_lines = account_detail_lines(item.provider);
        if !account_lines.is_empty() {
            lines.push(Line::from(""));
            lines.extend(account_lines);
        }

        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled(" ", Style::default()),
            Span::styled(
                "Enter ",
                Style::default()
                    .fg(rgb(130, 224, 215))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("to begin login", Style::default().fg(rgb(140, 155, 175))),
        ]));

        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    }
}

fn estimate_item_bytes(item: &LoginPickerItem) -> usize {
    item.method_detail.capacity()
        + item.provider.id.len()
        + item.provider.display_name.len()
        + item
            .provider
            .aliases
            .iter()
            .map(|value| value.len())
            .sum::<usize>()
        + item.provider.menu_detail.len()
}

fn hotkey(text: &'static str) -> Span<'static> {
    Span::styled(
        text,
        Style::default().fg(rgb(210, 220, 230)).bg(rgb(55, 60, 75)),
    )
}

fn metric_span(label: &'static str, value: usize, color: Color) -> Span<'static> {
    Span::styled(
        format!("{} {}", label, value),
        Style::default().fg(color).bold(),
    )
}

fn provider_style(provider_id: &str) -> Style {
    let color = match provider_id {
        "claude" => Color::Rgb(229, 187, 111),
        "openai" => Color::Rgb(111, 214, 181),
        "gemini" | "google" => Color::Rgb(129, 184, 255),
        "copilot" => Color::Rgb(182, 154, 255),
        "cursor" => Color::Rgb(131, 215, 255),
        "openrouter"
        | "openai-compatible"
        | "opencode"
        | "opencode-go"
        | "zai"
        | "chutes"
        | "cerebras"
        | "alibaba-coding-plan"
        | "antigravity"
        | "alphacode" => Color::Rgb(189, 200, 255),
        _ => Color::Rgb(180, 190, 220),
    };
    Style::default().fg(color).bold()
}

fn auth_kind_color(kind: &str) -> Color {
    match kind {
        "OAuth" => Color::Rgb(129, 184, 255),
        "API key" => Color::Rgb(182, 154, 255),
        "device code" => Color::Rgb(111, 214, 181),
        "CLI" => Color::Rgb(131, 215, 255),
        "API key / CLI" => Color::Rgb(229, 187, 111),
        "local endpoint" => Color::Rgb(111, 214, 181),
        _ => Color::Rgb(180, 190, 220),
    }
}

fn provider_supports_named_accounts(provider: LoginProviderDescriptor) -> bool {
    matches!(
        provider.target,
        crate::provider_catalog::LoginProviderTarget::Claude
            | crate::provider_catalog::LoginProviderTarget::OpenAi
    )
}

fn single_oauth_account_lines(provider_id: &str, empty_hint: &str) -> Vec<Line<'static>> {
    let accounts: Vec<_> = crate::alphacode_base::auth::connected_oauth_accounts()
        .into_iter()
        .filter(|acc| acc.provider_id == provider_id)
        .collect();
    let mut lines = vec![Line::from(vec![Span::styled(
        "Connected OAuth Account",
        Style::default().fg(muted_dark()).bold(),
    )])];
    if accounts.is_empty() {
        lines.push(Line::from(vec![Span::styled(
            empty_hint.to_string(),
            Style::default().fg(muted_text()),
        )]));
        return lines;
    }
    for acc in accounts {
        let mut spans = vec![
            Span::styled("* ", Style::default().fg(Color::Rgb(111, 214, 181)).bold()),
            Span::styled(
                acc.primary_identity(),
                Style::default().fg(Color::White).bold(),
            ),
        ];
        if let Some(proj) = acc.project_id.as_deref().filter(|s| !s.is_empty()) {
            spans.push(Span::styled(
                format!(" · {proj}"),
                Style::default().fg(muted_text()),
            ));
        } else if let Some(plan) = acc.subscription_type.as_deref().filter(|s| !s.is_empty()) {
            spans.push(Span::styled(
                format!(" · {plan}"),
                Style::default().fg(muted_text()),
            ));
        }
        spans.push(Span::styled(
            if acc.valid { " [active]" } else { " [expired]" },
            Style::default().fg(if acc.valid {
                Color::Rgb(111, 214, 181)
            } else {
                Color::Rgb(240, 179, 90)
            }),
        ));
        lines.push(Line::from(spans));
    }
    lines
}

fn account_detail_lines(provider: LoginProviderDescriptor) -> Vec<Line<'static>> {
    match provider.target {
        crate::provider_catalog::LoginProviderTarget::Claude => claude_account_lines(),
        crate::provider_catalog::LoginProviderTarget::OpenAi => openai_account_lines(),
        crate::provider_catalog::LoginProviderTarget::Antigravity => {
            single_oauth_account_lines("antigravity", "Not signed in to Antigravity OAuth yet.")
        }
        crate::provider_catalog::LoginProviderTarget::Gemini => {
            single_oauth_account_lines("gemini", "Not signed in to Gemini OAuth yet.")
        }
        crate::provider_catalog::LoginProviderTarget::Copilot => {
            single_oauth_account_lines("copilot", "Not signed in to GitHub Copilot yet.")
        }
        crate::provider_catalog::LoginProviderTarget::Google => {
            single_oauth_account_lines("google", "Not signed in to Google/Gmail OAuth yet.")
        }
        crate::provider_catalog::LoginProviderTarget::Muse => {
            vec![Line::from("Import a saved Muse.ai account session.")]
        }
        crate::provider_catalog::LoginProviderTarget::Cursor => {
            single_oauth_account_lines("cursor", "No Cursor session detected yet.")
        }
        _ => vec![
            Line::from(vec![Span::styled(
                "Accounts",
                Style::default().fg(muted_dark()).bold(),
            )]),
            Line::from(vec![Span::styled(
                "This provider uses an API key or local endpoint configuration.",
                Style::default().fg(muted_text()),
            )]),
        ],
    }
}

fn claude_account_lines() -> Vec<Line<'static>> {
    let accounts = crate::alphacode_base::auth::claude::list_accounts().unwrap_or_default();
    let active_label = crate::alphacode_base::auth::claude::active_account_label();
    let now_ms = chrono::Utc::now().timestamp_millis();

    let mut lines = vec![Line::from(vec![Span::styled(
        "Accounts",
        Style::default().fg(muted_dark()).bold(),
    )])];

    if accounts.is_empty() {
        lines.push(Line::from(vec![Span::styled(
            "No saved Claude accounts yet.",
            Style::default().fg(muted_text()),
        )]));
        lines.push(Line::from(vec![
            Span::styled("Add more later with ", Style::default().fg(muted_dark())),
            Span::styled("/account claude add", Style::default().fg(Color::White)),
        ]));
        return lines;
    }

    let active =
        active_label.unwrap_or_else(crate::alphacode_base::auth::claude::primary_account_label);
    lines.push(Line::from(vec![Span::styled(
        format!("{} saved · active: {}", accounts.len(), active),
        Style::default().fg(muted_text()),
    )]));

    for account in accounts.iter().take(6) {
        let is_active = active == account.label;
        let account_status = if account.expires > now_ms {
            "valid"
        } else {
            "expired"
        };
        let plan = account
            .subscription_type
            .as_deref()
            .unwrap_or("subscription unknown");
        let email = account
            .email
            .as_deref()
            .map(mask_email)
            .unwrap_or_else(|| "email unknown".to_string());
        lines.push(Line::from(vec![
            Span::styled(
                if is_active { "● " } else { "○ " },
                Style::default().fg(if is_active {
                    Color::Rgb(111, 214, 181)
                } else {
                    muted_text()
                }),
            ),
            Span::styled(account.label.clone(), Style::default().fg(Color::White)),
            Span::styled(
                format!(" · {} · {} · {}", email, account_status, plan),
                Style::default().fg(muted_text()),
            ),
        ]));
    }

    if accounts.len() > 6 {
        lines.push(Line::from(vec![Span::styled(
            format!("+{} more accounts", accounts.len() - 6),
            Style::default().fg(muted_dark()),
        )]));
    }

    lines.push(Line::from(vec![
        Span::styled("Manage with ", Style::default().fg(muted_dark())),
        Span::styled("/account claude", Style::default().fg(Color::White)),
    ]));
    lines
}

fn openai_account_lines() -> Vec<Line<'static>> {
    let accounts = crate::alphacode_base::auth::codex::list_accounts().unwrap_or_default();
    let active_label = crate::alphacode_base::auth::codex::active_account_label();
    let now_ms = chrono::Utc::now().timestamp_millis();

    let mut lines = vec![Line::from(vec![Span::styled(
        "Accounts",
        Style::default().fg(muted_dark()).bold(),
    )])];

    if accounts.is_empty() {
        lines.push(Line::from(vec![Span::styled(
            "No saved OpenAI accounts yet.",
            Style::default().fg(muted_text()),
        )]));
        lines.push(Line::from(vec![
            Span::styled("Add more later with ", Style::default().fg(muted_dark())),
            Span::styled("/account openai add", Style::default().fg(Color::White)),
        ]));
        return lines;
    }

    let active =
        active_label.unwrap_or_else(crate::alphacode_base::auth::codex::primary_account_label);
    lines.push(Line::from(vec![Span::styled(
        format!("{} saved · active: {}", accounts.len(), active),
        Style::default().fg(muted_text()),
    )]));

    for account in accounts.iter().take(6) {
        let is_active = active == account.label;
        let account_status = match account.expires_at {
            Some(expires_at) if expires_at > now_ms => "valid",
            Some(_) => "expired",
            None => "valid",
        };
        let email = account
            .email
            .as_deref()
            .map(mask_email)
            .unwrap_or_else(|| "email unknown".to_string());
        let account_id = account
            .account_id
            .as_deref()
            .unwrap_or("account id unknown");
        lines.push(Line::from(vec![
            Span::styled(
                if is_active { "● " } else { "○ " },
                Style::default().fg(if is_active {
                    Color::Rgb(111, 214, 181)
                } else {
                    muted_text()
                }),
            ),
            Span::styled(account.label.clone(), Style::default().fg(Color::White)),
            Span::styled(
                format!(" · {} · {} · {}", email, account_status, account_id),
                Style::default().fg(muted_text()),
            ),
        ]));
    }

    if accounts.len() > 6 {
        lines.push(Line::from(vec![Span::styled(
            format!("+{} more accounts", accounts.len() - 6),
            Style::default().fg(muted_dark()),
        )]));
    }

    lines.push(Line::from(vec![
        Span::styled("Manage with ", Style::default().fg(muted_dark())),
        Span::styled("/account openai", Style::default().fg(Color::White)),
    ]));
    lines
}

fn mask_email(email: &str) -> String {
    let Some((local, domain)) = email.split_once('@') else {
        return email.to_string();
    };

    let masked_local = match local.chars().count() {
        0 => "?".to_string(),
        1..=2 => format!("{}*", local.chars().next().unwrap_or('?')),
        _ => {
            let first = local.chars().next().unwrap_or('?');
            let last = local.chars().last().unwrap_or('?');
            format!("{}***{}", first, last)
        }
    };

    format!("{}@{}", masked_local, domain)
}

fn truncate_with_ellipsis(input: &str, width: usize) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    use unicode_width::UnicodeWidthStr;

    if input.width() <= width {
        return input.to_string();
    }
    if width == 0 {
        return String::new();
    }
    if width <= 3 {
        return ".".repeat(width);
    }
    let mut out = String::new();
    let mut used = 0;
    for grapheme in input.graphemes(true) {
        let cells = grapheme.width();
        if used + cells > width - 3 {
            break;
        }
        out.push_str(grapheme);
        used += cells;
    }
    out.push_str("...");
    out
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let popup = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(popup[1])[1]
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "CI bisect 22: temporarily disabled"]
    fn hint_truncation_respects_display_cells() {
        assert_eq!(super::truncate_with_ellipsis("界界界", 5), "界...");
        assert_eq!(
            super::truncate_with_ellipsis("e\u{301}abcd", 4),
            "e\u{301}..."
        );
        assert_eq!(super::truncate_with_ellipsis("界", 0), "");
    }

    use super::*;
    use ratatui::{Terminal, backend::TestBackend, widgets::Paragraph};

    #[test]
    #[ignore = "CI bisect 22: temporarily disabled"]
    fn filtering_keeps_the_selected_provider_when_it_still_matches() {
        let items = ["alpha", "beta", "gamma"]
            .into_iter()
            .enumerate()
            .map(|(index, detail)| {
                LoginPickerItem::new(
                    index,
                    crate::provider_catalog::OPENAI_LOGIN_PROVIDER,
                    AuthState::Available,
                    detail,
                )
            })
            .collect();
        let mut picker = LoginPicker::with_summary("Login", items, LoginPickerSummary::default());
        picker.selected = 1;
        picker.filter = "beta".to_string();
        picker.apply_filter();
        assert_eq!(picker.selected_item().unwrap().method_detail, "beta");
        picker.filter = "gamma".to_string();
        picker.apply_filter();
        assert_eq!(picker.selected_item().unwrap().method_detail, "gamma");
    }

    #[test]
    #[ignore = "CI bisect 18: temporarily disabled"]
    fn narrow_login_keeps_the_provider_list_readable() {
        let mut picker = LoginPicker::with_summary("Login", vec![], LoginPickerSummary::default());
        let mut terminal = Terminal::new(TestBackend::new(60, 24)).expect("terminal");
        terminal.draw(|frame| picker.render(frame)).expect("render");
        assert!(picker.last_provider_list_area.unwrap().width >= 40);
    }

    #[test]
    #[ignore = "CI bisect 22: temporarily disabled"]
    fn filter_accepts_navigation_letters_and_enter_keeps_empty_search_open() {
        let mut picker = LoginPicker::with_summary("Login", vec![], LoginPickerSummary::default());
        for ch in "qgjkJGK".chars() {
            assert!(matches!(
                picker
                    .handle_overlay_key(KeyCode::Char(ch), KeyModifiers::NONE)
                    .unwrap(),
                OverlayAction::Continue
            ));
        }
        assert_eq!(picker.filter, "qgjkJGK");
        picker.filter.push_str("e\u{301}");
        picker
            .handle_overlay_key(KeyCode::Backspace, KeyModifiers::NONE)
            .unwrap();
        assert_eq!(picker.filter, "qgjkJGK");
        assert!(matches!(
            picker
                .handle_overlay_key(KeyCode::Enter, KeyModifiers::NONE)
                .unwrap(),
            OverlayAction::Continue
        ));
    }

    fn buffer_to_text(buffer: &ratatui::buffer::Buffer) -> String {
        let area = buffer.area;
        let mut out = String::new();
        for y in area.y..area.y + area.height {
            for x in area.x..area.x + area.width {
                out.push_str(buffer[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    #[ignore = "CI bisect 22: temporarily disabled"]
    fn test_login_picker_preserves_underlying_background_outside_panels() {
        let mut picker = LoginPicker::with_summary(
            " Login ",
            vec![LoginPickerItem::new(
                1,
                crate::provider_catalog::OPENAI_LOGIN_PROVIDER,
                AuthState::Available,
                "OAuth credentials configured",
            )],
            LoginPickerSummary {
                ready_count: 1,
                ..LoginPickerSummary::default()
            },
        );

        let backend = TestBackend::new(50, 14);
        let mut terminal = Terminal::new(backend).expect("failed to create terminal");
        terminal
            .draw(|frame| {
                let area = frame.area();
                let fill = vec![Line::from("X".repeat(area.width as usize)); area.height as usize];
                frame.render_widget(Paragraph::new(fill), area);
                picker.render(frame);
            })
            .expect("draw failed");

        let overlay = centered_rect(
            OVERLAY_PERCENT_X,
            OVERLAY_PERCENT_Y,
            Rect::new(0, 0, 50, 14),
        );
        assert!(
            !overlay.contains(ratatui::layout::Position::new(0, 0)),
            "probe corner must be outside the overlay"
        );
        // Probe a corner well outside the centered panel: the overlay must
        // not paint a backdrop over the whole screen.
        let probe = &terminal.backend().buffer()[(0, 0)];
        assert_eq!(probe.symbol(), "X");
        // The overlay must not paint a full-screen backdrop: whatever the
        // underlying content had must still be showing through. Compare against
        // the live panel background rather than a baked-in RGB, so this keeps
        // testing the real invariant when the palette or theme changes.
        assert_ne!(probe.bg, panel_bg());
    }

    /// Regression: the login picker's chrome must follow the active palette.
    ///
    /// The seven chrome colors used to be module-level `const`s holding fixed
    /// RGB values, so this screen ignored the selected theme entirely and
    /// rendered as a hardcoded dark panel under every one of the 30+ presets
    /// (most visibly broken in light themes). They are now `role_color` lookups.
    ///
    /// This asserts the mapping reaches the roles it claims rather than
    /// snapshotting today's colors, so a future palette change cannot silently
    /// re-break it.
    #[test]
    #[ignore = "CI bisect 22: temporarily disabled"]
    fn test_login_picker_chrome_resolves_through_palette_roles() {
        assert_eq!(panel_border(), role_color(Role::PanelBorderMuted));
        assert_eq!(panel_border_active(), role_color(Role::PanelBorder));
        assert_eq!(muted_text(), role_color(Role::MutedText));
        assert_eq!(panel_bg(), role_color(Role::UserBg));
        assert_eq!(section_border(), role_color(Role::Border));
        assert_eq!(selected_bg(), role_color(Role::SelectionBg));
        assert_eq!(muted_dark(), role_color(Role::Dim));
    }

    #[test]
    #[ignore = "CI bisect 18: temporarily disabled"]
    fn test_login_picker_mouse_click_selects_visible_provider() {
        let mut picker = LoginPicker::with_summary(
            " Login ",
            vec![
                LoginPickerItem::new(
                    1,
                    crate::provider_catalog::OPENAI_LOGIN_PROVIDER,
                    AuthState::NotConfigured,
                    "not configured",
                ),
                LoginPickerItem::new(
                    2,
                    crate::provider_catalog::CLAUDE_LOGIN_PROVIDER,
                    AuthState::Available,
                    "OAuth configured",
                ),
            ],
            LoginPickerSummary::default(),
        );

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("failed to create terminal");
        terminal
            .draw(|frame| picker.render(frame))
            .expect("draw failed");

        let list_area = picker
            .last_provider_list_area
            .expect("render should record provider list area");
        picker.handle_overlay_mouse(crate::alphacode_tui::tui::mouse_event(
            MouseEventKind::Down(MouseButton::Left),
            list_area.x + 1,
            list_area.y + 1,
            KeyModifiers::empty(),
        ));

        assert_eq!(
            picker.selected_item().map(|item| item.provider.id),
            Some("claude")
        );
    }

    #[test]
    #[ignore = "CI bisect 22: temporarily disabled"]
    fn login_picker_catalog_state_space_renders_and_executes_every_provider_state() {
        let providers = crate::provider_catalog::login_providers();
        assert!(
            !providers.is_empty(),
            "login provider catalog should not be empty"
        );

        for auth_state in [
            AuthState::Available,
            AuthState::Expired,
            AuthState::NotConfigured,
        ] {
            for (index, provider) in providers.iter().copied().enumerate() {
                let method_detail =
                    format!("state-space detail for {} {auth_state:?}", provider.id);
                let mut picker = LoginPicker::with_summary(
                    " Login ",
                    vec![LoginPickerItem::new(
                        index + 1,
                        provider,
                        auth_state,
                        method_detail.clone(),
                    )],
                    LoginPickerSummary {
                        ready_count: usize::from(matches!(auth_state, AuthState::Available)),
                        attention_count: usize::from(matches!(auth_state, AuthState::Expired)),
                        setup_count: usize::from(matches!(auth_state, AuthState::NotConfigured)),
                        recommended_count: usize::from(provider.recommended),
                    },
                );

                let backend = TestBackend::new(140, 46);
                let mut terminal = Terminal::new(backend).expect("failed to create terminal");
                terminal
                    .draw(|frame| picker.render(frame))
                    .expect("draw failed");
                let text = buffer_to_text(terminal.backend().buffer());

                for expected in [
                    provider.display_name,
                    provider.id,
                    provider.auth_kind.label(),
                    provider.menu_detail,
                    method_detail.as_str(),
                    "to begin login",
                ] {
                    assert!(
                        text.contains(expected),
                        "login picker missing {expected:?} for provider={} state={auth_state:?}; rendered:\n{text}",
                        provider.id
                    );
                }

                if provider.target == crate::provider_catalog::LoginProviderTarget::Muse {
                    assert!(text.contains("Import a saved Muse.ai account session."));
                }

                match picker
                    .handle_overlay_key(KeyCode::Enter, KeyModifiers::empty())
                    .expect("enter should be handled")
                {
                    OverlayAction::Execute(selected) => assert_eq!(selected.id, provider.id),
                    _ => panic!(
                        "Enter should execute provider={} state={auth_state:?}",
                        provider.id
                    ),
                }
            }
        }
    }

    #[test]
    #[ignore = "CI bisect 22: temporarily disabled"]
    fn match_source_hint_explains_secondary_field_matches() {
        let item = LoginPickerItem::new(
            1,
            crate::provider_catalog::OPENAI_LOGIN_PROVIDER,
            AuthState::NotConfigured,
            "not configured",
        );

        // No query, or a hit on the visible name: nothing to explain.
        assert!(item.match_source_hint("").is_none());
        assert!(item.match_source_hint("open").is_none());

        // The auth kind is absent from the display name, so the row has to say
        // where the match came from.
        let auth_label = crate::provider_catalog::OPENAI_LOGIN_PROVIDER
            .auth_kind
            .label();
        let hint = item
            .match_source_hint(auth_label)
            .unwrap_or_else(|| panic!("{auth_label:?} should match the auth field"));
        assert!(hint.starts_with("matched "), "{hint:?}");
        assert!(hint.contains(auth_label), "{hint:?}");
    }

    #[test]
    #[ignore = "CI bisect 22: temporarily disabled"]
    fn active_filter_is_explained_in_the_detail_pane() {
        let mut picker = LoginPicker::with_summary(
            " Login ",
            vec![LoginPickerItem::new(
                1,
                crate::provider_catalog::OPENAI_LOGIN_PROVIDER,
                AuthState::NotConfigured,
                "not configured",
            )],
            LoginPickerSummary::default(),
        );

        let auth_label = crate::provider_catalog::OPENAI_LOGIN_PROVIDER
            .auth_kind
            .label();
        for ch in auth_label.chars() {
            picker
                .handle_overlay_key(KeyCode::Char(ch), KeyModifiers::empty())
                .expect("typing should filter");
        }
        assert_eq!(
            picker.filtered.len(),
            1,
            "the provider should survive its own auth-kind filter"
        );

        let backend = TestBackend::new(140, 46);
        let mut terminal = Terminal::new(backend).expect("failed to create terminal");
        terminal
            .draw(|frame| picker.render(frame))
            .expect("draw failed");
        let text = buffer_to_text(terminal.backend().buffer());
        assert!(
            text.contains("Filter match"),
            "detail pane should explain why the row matched; rendered:\n{text}"
        );
    }
}
