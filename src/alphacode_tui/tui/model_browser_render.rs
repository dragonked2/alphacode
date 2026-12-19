//! Render helpers for the model browser — Phase 2c of the TUI 100x plan.
//!
//! Provides:
//! - 3-column layout renderer (facets | rows | detail)
//! - 1..9 hotkey jump for the visible rows
//! - Tab to cycle sort modes
//! - Facet chip layout with counts and active markers
//!
//! # Layout
//!
//! ```text
//!   keys: Tab sort | 1-9 jump | f facet | Ctrl+O default | Ctrl+N favorite | Esc close
//!   \u{250c}\u{2500} /model \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2510}
//!   \u{2502} FACETS       \u{2502} MODELS                       \u{2502} DETAIL                            \u{2502}
//!   \u{2502} \u{25cb} Anthropic  \u{2502} 1. claude-opus-4-6  \u{2190}current\u{2502} Provider   Anthropic              \u{2502}
//!   \u{2502} \u{25cb} OpenAI     \u{2502} 2. claude-sonnet-4-5       \u{2502} Auth       OAuth                   \u{2502}
//!   \u{2502} \u{25cb} Gemini     \u{2502} 3. gpt-5.5                 \u{2502} Context    200k                    \u{2502}
//!   \u{2502} \u{25cb} OpenRouter \u{2502} 4. gpt-5.4-mini   [fast]   \u{2502} $/M        $3 / $15                \u{2502}
//!   \u{2502} \u{25cb} ...        \u{2502} ...                        \u{2502} Tools      \u{2713} Vision \u{2713} Reasoning \u{2502}
//!   \u{2514}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2518}
//!   Sort: For you \u{2022} 12 models \u{2022} type / to search
//! ```

use crossterm::event::KeyCode;
use ratatui::prelude::*;
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};

use super::query_highlight;
use crate::alphacode_tui_style::palette::{Role, role_color};

use crate::alphacode_tui::tui::RouteDetailSeverity;
#[allow(unused_imports)]
use crate::alphacode_tui::tui::model_browser::{
    BrowserRow, Capability, FacetState, ModelBrowserState, ModelTier, SortMode,
};

/// A column-key event produced by the picker when the user types 1..9.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserKey {
    /// Move cursor to the n-th visible row (clamped).
    Jump(usize),
    /// Cycle to the next sort mode.
    CycleSort,
    /// Toggle the provider chip with the given label (1..n).
    ToggleProvider(usize),
    /// Toggle the tier chip with the given index.
    ToggleTier(usize),
    /// Toggle the capability chip with the given index.
    ToggleCapability(usize),
    /// Clear every facet.
    ClearFacets,
}

/// Top hotkey hint printed above the browser box.
pub fn top_hint_line() -> Line<'static> {
    Line::from(vec![
        Span::styled(
            " Enter",
            Style::default()
                .fg(role_color(Role::Accent))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            " select  ",
            Style::default().fg(role_color(Role::MutedText)),
        ),
        Span::styled(
            "Up/Down",
            Style::default()
                .fg(role_color(Role::Accent))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            " navigate  ",
            Style::default().fg(role_color(Role::MutedText)),
        ),
        Span::styled(
            "Tab",
            Style::default()
                .fg(role_color(Role::Accent))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" sort  ", Style::default().fg(role_color(Role::MutedText))),
        Span::styled(
            "1-9",
            Style::default()
                .fg(role_color(Role::Accent))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" jump  ", Style::default().fg(role_color(Role::MutedText))),
        Span::styled(
            "p",
            Style::default()
                .fg(role_color(Role::Accent))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            " provider  ",
            Style::default().fg(role_color(Role::MutedText)),
        ),
        Span::styled(
            "t",
            Style::default()
                .fg(role_color(Role::Accent))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" tier  ", Style::default().fg(role_color(Role::MutedText))),
        Span::styled(
            "c",
            Style::default()
                .fg(role_color(Role::Accent))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            " capability  ",
            Style::default().fg(role_color(Role::MutedText)),
        ),
        Span::styled(
            "Esc",
            Style::default()
                .fg(role_color(Role::Accent))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" close", Style::default().fg(role_color(Role::MutedText))),
    ])
}

/// Bottom status hint: the live search field, the visible count and the sort
/// mode.
///
/// The search box is rendered here (rather than inside the result list) so the
/// query stays visible no matter how far the list is scrolled — the previous
/// layout only hinted "type to search" and never echoed what was typed.
pub fn bottom_hint_line(state: &ModelBrowserState) -> Line<'static> {
    let count = state.filtered.len();
    let total = state.rows.len();
    let query = state.facets.text.trim();
    let mut spans = Vec::new();
    spans.push(Span::styled(
        " Search ",
        Style::default().fg(role_color(Role::MutedText)),
    ));
    if query.is_empty() {
        spans.push(Span::styled(
            "Type to filter models...",
            Style::default()
                .fg(role_color(Role::MutedText))
                .add_modifier(Modifier::ITALIC),
        ));
    } else {
        spans.push(Span::styled(
            query.to_string(),
            Style::default().fg(role_color(Role::AiText)),
        ));
        spans.push(Span::styled(
            "â–",
            Style::default().fg(role_color(Role::Accent)),
        ));
        spans.push(Span::styled(
            format!(
                " {count} match{}{}",
                if count == 1 { "" } else { "es" },
                if state.loading.is_some() {
                    " so far"
                } else {
                    ""
                }
            ),
            Style::default().fg(if count == 0 {
                role_color(Role::Error)
            } else {
                role_color(Role::MutedText)
            }),
        ));
        spans.push(Span::styled("  ", Style::default()));
    }
    spans.extend([Span::styled(
        format!(" Sort: {} ", state.sort.label()),
        Style::default()
            .fg(role_color(Role::Accent))
            .add_modifier(Modifier::BOLD),
    )]);
    spans.push(Span::styled(
        format!("\u{2022} {count}/{total} models  "),
        Style::default().fg(role_color(Role::MutedText)),
    ));
    if state.loading.is_some() {
        spans.push(Span::styled(
            "\u{2022} loading\u{2026}",
            Style::default().fg(role_color(Role::Warning)),
        ));
    } else if state.facets.active_count() > 0 {
        spans.push(Span::styled(
            format!("\u{2022} {} filter(s) ", state.facets.active_count()),
            Style::default().fg(role_color(Role::ModelName)),
        ));
    }
    Line::from(spans)
}

/// Render the facets column.
pub fn render_facets(
    state: &ModelBrowserState,
    providers: &[String],
    area: Rect,
    buf: &mut Buffer,
) {
    let counts = provider_counts(state);
    let lookup: std::collections::HashMap<_, _> = counts.into_iter().collect();
    let rows = providers
        .iter()
        .map(|p| (p.as_str(), lookup.get(p.as_str()).copied().unwrap_or(0)));
    paint_facets(state, rows, area, buf);
}

fn paint_facets<'a>(
    state: &ModelBrowserState,
    providers: impl Iterator<Item = (&'a str, usize)>,
    area: Rect,
    buf: &mut Buffer,
) {
    let items: Vec<ListItem> = providers
        .take(area.height as usize)
        .enumerate()
        .map(|(idx, (p, count))| {
            let active = state.facets.providers.contains(p);
            let marker = if active { "\u{25cf}" } else { "\u{25cb}" };
            let color = if active {
                role_color(Role::ModelName)
            } else {
                role_color(Role::MutedText)
            };
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("{} ", marker),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{:>2}. ", idx + 1),
                    Style::default().fg(role_color(Role::MutedText)),
                ),
                Span::styled(p, Style::default().fg(role_color(Role::AiText))),
                Span::styled(
                    format!("  ({count})"),
                    Style::default().fg(role_color(Role::MutedText)),
                ),
            ]))
        })
        .collect();

    let block = Block::default()
        .borders(Borders::RIGHT)
        .border_style(Style::default().fg(role_color(Role::MutedText)))
        .title(Span::styled(
            " PROVIDER ",
            Style::default().fg(role_color(Role::Accent)),
        ));
    let list = List::new(items).block(block);
    ratatui::prelude::Widget::render(list, area, buf);
}

/// Render the models column.
pub fn render_models(state: &ModelBrowserState, area: Rect, buf: &mut Buffer) {
    let models_block = || {
        Block::default()
            .borders(Borders::RIGHT)
            .border_style(Style::default().fg(role_color(Role::MutedText)))
            .title(Span::styled(
                if state.filtered.len() < state.rows.len() && area.width >= 28 {
                    format!(
                        " MODELS ({} of {}) ",
                        state.filtered.len(),
                        state.rows.len()
                    )
                } else {
                    format!(" MODELS ({}) ", state.filtered.len())
                },
                Style::default().fg(role_color(Role::Accent)),
            ))
    };

    // A picker that goes silently blank when a query stops matching reads as
    // "broken"; say what happened and how to get back instead.
    if state.filtered.is_empty() {
        if !state.rows.is_empty() && (area.height < 3 || area.width < 25) {
            Paragraph::new(Line::from(vec![
                Span::styled("Esc", Style::default().fg(role_color(Role::Accent)).bold()),
                Span::raw(" reset"),
                Span::raw(" · No matches"),
            ]))
            .render(area, buf);
            return;
        }
        Paragraph::new(empty_state_lines(state))
            .block(models_block())
            .wrap(Wrap { trim: false })
            .render(area, buf);
        return;
    }

    // The list reserves `\u{25b8} ` for the selection symbol on every row, and the
    // block paints a right border, so the usable row width is three columns
    // narrower than the area.
    let models_width = area.width.saturating_sub(3) as usize;
    let height = models_block().inner(area).height as usize;
    if height == 0 {
        models_block().render(area, buf);
        return;
    }
    let start = state
        .selected
        .saturating_sub(height / 2)
        .min(state.filtered.len().saturating_sub(height));
    let end = (start + height).min(state.filtered.len());

    let items: Vec<ListItem> = state.filtered[start..end]
        .iter()
        .enumerate()
        .map(|(idx, &row_idx)| {
            let row = &state.rows[row_idx];
            let absolute = start + idx;
            let is_selected = absolute == state.selected;
            let n = absolute + 1;
            let num_pad = if models_width >= 16 {
                format!("{:>3}. ", n.min(999))
            } else {
                String::new()
            };
            let number_width = num_pad.len();
            let show_current = row.is_current && models_width >= 28;
            let show_default = row.is_default && models_width >= 44;
            let show_tier = models_width >= 56;

            let mut spans = vec![Span::styled(
                num_pad,
                if is_selected {
                    Style::default()
                        .fg(role_color(Role::Warning))
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(role_color(Role::MutedText))
                },
            )];

            // Mark the characters the search matched, and keep them on screen
            // when the name is wider than the column.
            let name_style = if is_selected {
                Style::default()
                    .fg(role_color(Role::Accent))
                    .add_modifier(Modifier::BOLD)
            } else if row.is_favorite {
                Style::default().fg(role_color(Role::ModelName))
            } else {
                Style::default().fg(role_color(Role::AiText))
            };
            let hit_style = Style::default()
                .fg(role_color(Role::Warning))
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
            let badge_width = number_width
                + usize::from(show_current) * 10
                + usize::from(show_default) * 9
                + if show_tier {
                    3 + row.tier.label().len()
                } else {
                    0
                };
            let name_budget = models_width.saturating_sub(badge_width);
            spans.extend(query_highlight::highlight_within(
                row.pretty_name(),
                &state.facets.text,
                name_budget,
                name_style,
                hit_style,
            ));
            if show_current {
                spans.push(Span::styled(
                    "  \u{2190}current",
                    Style::default()
                        .fg(role_color(Role::Success))
                        .add_modifier(Modifier::BOLD),
                ));
            }
            if show_default {
                spans.push(Span::styled(
                    "  default",
                    Style::default()
                        .fg(role_color(Role::Accent))
                        .add_modifier(Modifier::ITALIC),
                ));
            }
            if show_tier {
                let tier_label = format!(" [{}]", row.tier.label());
                spans.push(Span::styled(
                    tier_label,
                    Style::default().fg(tier_color(row.tier)),
                ));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();

    let block = models_block();

    let list = List::new(items)
        .block(block)
        .highlight_style(
            Style::default()
                .bg(role_color(Role::SelectionBg))
                .fg(role_color(Role::AiText))
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("\u{25b8} ");
    let mut state_for_list =
        ListState::default().with_selected(Some(state.selected.saturating_sub(start)));
    StatefulWidget::render(list, area, buf, &mut state_for_list);
}

/// Render the detail column for the currently-selected row.
pub fn render_detail(state: &ModelBrowserState, area: Rect, buf: &mut Buffer) {
    let mut lines: Vec<Line> = Vec::new();
    if let Some(row) = state.selected_row() {
        lines.push(Line::from(Span::styled(
            row.pretty_name().to_string(),
            Style::default()
                .fg(role_color(Role::Accent))
                .add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(""));
        lines.push(detail_row(
            "Provider",
            &row.provider,
            role_color(Role::AiText),
        ));
        lines.push(detail_row(
            "Auth",
            &row.api_method,
            role_color(Role::AiText),
        ));
        if let Some(c) = row.context_window {
            lines.push(detail_row(
                "Context",
                &format!("{}k tokens", c / 1000),
                role_color(Role::AiText),
            ));
        }
        if let Some(c) = row.cost_in_micros {
            let dollars = c as f64 / 1_000_000.0;
            lines.push(detail_row(
                "$/M in/out",
                &format!("${:.2}", dollars),
                if dollars < 1.0 {
                    role_color(Role::Success)
                } else {
                    role_color(Role::AiText)
                },
            ));
        }
        if !row.capabilities.is_empty() {
            let caps: Vec<&str> = row.capabilities.iter().map(|c| c.label()).collect();
            lines.push(detail_row(
                "Caps",
                &caps.join(" \u{2022} "),
                role_color(Role::AiText),
            ));
        }
        if let Some(detail) = &row.detail {
            lines.push(Line::from(""));
            let style = match row.detail_severity {
                RouteDetailSeverity::Unavailable => Style::default()
                    .fg(role_color(Role::Error))
                    .add_modifier(Modifier::BOLD),
                RouteDetailSeverity::Warn => Style::default().fg(role_color(Role::Warning)),
                RouteDetailSeverity::Info => Style::default().fg(role_color(Role::Accent)),
                RouteDetailSeverity::None => Style::default().fg(role_color(Role::MutedText)),
            };
            lines.push(Line::from(Span::styled(detail.clone(), style)));
        }
    } else {
        lines.push(Line::from(Span::styled(
            "(no selection)",
            Style::default().fg(role_color(Role::MutedText)),
        )));
    }
    let para = Paragraph::new(lines).block(Block::default().borders(Borders::NONE).title(
        Span::styled(" DETAIL ", Style::default().fg(role_color(Role::Accent))),
    ));
    para.render(area, buf);
}

fn detail_row(label: &str, value: &str, color: Color) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!("{:<12} ", label),
            Style::default().fg(role_color(Role::MutedText)),
        ),
        Span::styled(value.to_string(), Style::default().fg(color)),
    ])
}

/// Lines shown in place of the result list when nothing matches.
fn empty_state_lines(state: &ModelBrowserState) -> Vec<Line<'static>> {
    if state.rows.is_empty() {
        let mut lines = vec![Line::from(Span::styled(
            if state.loading.is_some() {
                "Loading models..."
            } else {
                "No models available for this provider yet."
            },
            Style::default().fg(role_color(Role::MutedText)),
        ))];
        if state.loading.is_some() {
            lines.push(Line::from(Span::styled(
                "Fetching the latest catalog — this should only take a moment.",
                Style::default().fg(role_color(Role::MutedText)),
            )));
        } else {
            lines.push(Line::from(Span::styled(
                "Try /login to connect a provider, or /refresh-model-list to reload.",
                Style::default().fg(role_color(Role::MutedText)),
            )));
        }
        return lines;
    }

    let query = state.facets.text.trim();
    if query.is_empty() {
        return vec![
            Line::from(Span::styled(
                "No models match the active filters.",
                Style::default().fg(role_color(Role::MutedText)),
            )),
            Line::from(Span::styled(
                "Try clearing a filter, or press Esc to reset everything.",
                Style::default().fg(role_color(Role::MutedText)),
            )),
        ];
    }

    vec![
        Line::styled(
            "No models match",
            Style::default().fg(role_color(Role::MutedText)),
        ),
        Line::from(vec![
            Span::styled("Esc", Style::default().fg(role_color(Role::Accent)).bold()),
            Span::raw(" clears filters  •  try a shorter search"),
        ]),
        Line::styled(
            format!("Search: \"{}\"", query),
            Style::default().fg(role_color(Role::MutedText)),
        ),
    ]
}

fn tier_color(tier: ModelTier) -> Color {
    match tier {
        ModelTier::Free => role_color(Role::Success),
        ModelTier::Fast => role_color(Role::Warning),
        ModelTier::Standard => role_color(Role::AiText),
        ModelTier::Premium => role_color(Role::ModelName),
    }
}

/// Compute the visible provider list, sorted by count descending.
pub fn visible_providers(state: &ModelBrowserState) -> Vec<String> {
    provider_counts(state)
        .into_iter()
        .map(|(p, _)| p.to_owned())
        .collect()
}

fn provider_counts(state: &ModelBrowserState) -> Vec<(&str, usize)> {
    // Preserve first-seen order for ties so provider shortcuts remain stable.
    let mut positions = std::collections::HashMap::new();
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for row in &state.rows {
        let provider = row.provider.as_str();
        let index = *positions.entry(provider).or_insert_with(|| {
            counts.push((provider, 0));
            counts.len() - 1
        });
        counts[index].1 += 1;
    }
    counts.sort_by_key(|&(_, count)| std::cmp::Reverse(count));
    counts
}

/// Render the entire browser into a single area. Caller is responsible for
/// surrounding the browser with its hint lines.
pub fn render_browser(state: &ModelBrowserState, area: Rect, buf: &mut Buffer) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    // Keep model selection usable when three columns would crowd out the list.
    if state.filtered.is_empty() || area.width < 72 || area.height < 5 {
        render_models(state, area, buf);
        return;
    }
    let providers = provider_counts(state);
    let facets_w = (area.width / 4).clamp(14, 22);
    let detail_w = (area.width / 3).clamp(20, 36);
    let models_w = area.width.saturating_sub(facets_w + detail_w);

    let chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(facets_w),
            Constraint::Length(models_w),
            Constraint::Length(detail_w),
        ])
        .split(area);

    paint_facets(state, providers.into_iter(), chunks[0], buf);
    render_models(state, chunks[1], buf);
    render_detail(state, chunks[2], buf);
}

/// Map a key to a `BrowserKey`. Caller is expected to filter for key events.
pub fn map_key(code: KeyCode) -> Option<BrowserKey> {
    match code {
        KeyCode::Tab => Some(BrowserKey::CycleSort),
        KeyCode::Esc => Some(BrowserKey::ClearFacets),
        KeyCode::Char(c @ '1'..='9') => {
            let n = (c as u8 - b'0') as usize;
            Some(BrowserKey::Jump(n))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_tui::tui::model_browser::ModelBrowserState;
    use ratatui::backend::TestBackend;

    fn row_with(name: &str, provider: &str, tier: ModelTier) -> BrowserRow {
        BrowserRow {
            model: name.into(),
            provider: provider.into(),
            api_method: "x".into(),
            available: true,
            tier,
            capabilities: vec![Capability::Tools],
            context_window: Some(200_000),
            cost_in_micros: Some(3_000_000),
            cost_out_micros: Some(15_000_000),
            avg_response_ms: 0,
            usage_count: 0,
            last_used_secs: None,
            is_favorite: false,
            is_current: false,
            is_default: false,
            created_date: None,
            detail: None,
            detail_severity: RouteDetailSeverity::None,
            score_for_you: 0.0,
            score_newest: 0.0,
            score_cheapest: 0.0,
            score_fastest: 0.0,
        }
    }

    #[test]
    fn top_hint_includes_shortcuts() {
        let line = top_hint_line();
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.contains("Tab"));
        assert!(text.contains("1-9"));
        assert!(text.contains("Esc"));
    }

    #[test]
    fn bottom_hint_reports_count() {
        let state = ModelBrowserState::new(vec![row_with("a", "X", ModelTier::Standard)]);
        let line = bottom_hint_line(&state);
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.contains("1/1"));
    }

    #[test]
    fn bottom_hint_reports_loading() {
        let mut state = ModelBrowserState::skeleton();
        state.loading = Some(8);
        let line = bottom_hint_line(&state);
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.contains("loading"));
    }

    #[test]
    fn bottom_hint_reports_filters() {
        let mut state = ModelBrowserState::new(vec![row_with("a", "X", ModelTier::Standard)]);
        state.facets.providers.insert("X".into());
        let line = bottom_hint_line(&state);
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.contains("filter"));
    }

    #[test]
    fn sorting_preserves_selection_and_source_indices() {
        let mut first = row_with("zeta", "B", ModelTier::Fast);
        let mut second = row_with("alpha", "A", ModelTier::Standard);
        first.score_newest = 1.0;
        second.score_newest = 2.0;
        let mut state = ModelBrowserState::new(vec![first, second]);
        state.cycle_sort();
        assert_eq!(state.filtered, [1, 0]);
        assert_eq!(state.selected_row().unwrap().model, "zeta");
        assert_eq!(state.rows[0].model, "zeta");
        state.facets.text = "A".into();
        state.recompute_filtered();
        assert_eq!(state.filtered, [1, 0]);
        assert_eq!(visible_providers(&state), ["B", "A"]);
    }

    #[test]
    fn visible_providers_dedups() {
        let rows = vec![
            row_with("a", "Anthropic", ModelTier::Standard),
            row_with("b", "Anthropic", ModelTier::Standard),
            row_with("c", "OpenAI", ModelTier::Standard),
        ];
        let state = ModelBrowserState::new(rows);
        let providers = visible_providers(&state);
        assert_eq!(providers.len(), 2);
    }

    #[test]
    fn map_key_handles_digits() {
        assert!(matches!(
            map_key(KeyCode::Char('1')),
            Some(BrowserKey::Jump(1))
        ));
        assert!(matches!(
            map_key(KeyCode::Char('9')),
            Some(BrowserKey::Jump(9))
        ));
        assert!(map_key(KeyCode::Char('0')).is_none());
    }

    #[test]
    fn map_key_handles_specials() {
        assert!(matches!(map_key(KeyCode::Tab), Some(BrowserKey::CycleSort)));
        assert!(matches!(
            map_key(KeyCode::Esc),
            Some(BrowserKey::ClearFacets)
        ));
    }

    #[test]
    fn render_browser_paints_three_columns() {
        let backend = TestBackend::new(120, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let state = ModelBrowserState::new(vec![
            row_with("a", "Anthropic", ModelTier::Premium),
            row_with("b", "OpenAI", ModelTier::Standard),
        ]);
        terminal
            .draw(|f| {
                let area = f.area();
                render_browser(&state, area, f.buffer_mut());
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let mut s = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                s.push_str(buf[(x, y)].symbol());
            }
        }
        assert!(s.contains("Anthropic"));
        assert!(s.contains("OpenAI"));
    }

    #[test]
    fn render_browser_handles_narrow_terminal() {
        let backend = TestBackend::new(20, 5);
        let mut terminal = Terminal::new(backend).unwrap();
        let state = ModelBrowserState::new(vec![row_with("a", "X", ModelTier::Standard)]);
        terminal
            .draw(|f| {
                render_browser(&state, f.area(), f.buffer_mut());
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let text: String = buf.content.iter().map(|cell| cell.symbol()).collect();
        assert!(text.contains("MODELS"));
        assert!(text.contains("a"));
    }

    #[test]
    fn tier_color_distinguishes_tiers() {
        assert_ne!(tier_color(ModelTier::Free), tier_color(ModelTier::Premium));
    }

    #[test]
    fn narrow_model_picker_prioritizes_model_names_over_badges() {
        let mut row = row_with("alphabet-model", "X", ModelTier::Premium);
        row.is_current = true;
        row.is_default = true;
        let state = ModelBrowserState::new(vec![row]);
        for width in [12, 20, 32, 48, 71, 100] {
            let mut terminal = Terminal::new(TestBackend::new(width, 8)).unwrap();
            terminal
                .draw(|frame| render_models(&state, frame.area(), frame.buffer_mut()))
                .unwrap();
            let buf = terminal.backend().buffer();
            let text: String = buf.content.iter().map(|cell| cell.symbol()).collect();
            assert!(
                text.contains("alpha"),
                "model name hidden at {width}: {text}"
            );
        }
    }

    #[test]
    fn empty_state_does_not_panic() {
        let backend = TestBackend::new(80, 12);
        let mut terminal = Terminal::new(backend).unwrap();
        let state = ModelBrowserState::new(vec![]);
        terminal
            .draw(|f| {
                render_browser(&state, f.area(), f.buffer_mut());
            })
            .unwrap();
    }

    #[test]
    fn detail_panel_shows_cost() {
        let row = row_with("a", "Anthropic", ModelTier::Premium);
        let mut state = ModelBrowserState::new(vec![row]);
        state.selected = 0;
        state.recompute_filtered();
        let backend = TestBackend::new(80, 16);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                render_browser(&state, f.area(), f.buffer_mut());
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let mut s = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                s.push_str(buf[(x, y)].symbol());
            }
        }
        assert!(s.contains("Context"));
        assert!(s.contains("$"));
    }

    #[test]
    fn facet_state_helpers() {
        let mut facets = FacetState::default();
        assert!(facets.is_empty());
        facets.providers.insert("X".into());
        facets.text = "cl".into();
        assert_eq!(facets.active_count(), 2);
        facets.clear();
        assert!(facets.is_empty());
    }

    #[test]
    fn sort_label_includes_all_modes() {
        for mode in [
            SortMode::ForYou,
            SortMode::Newest,
            SortMode::Cheapest,
            SortMode::Fastest,
            SortMode::Alpha,
        ] {
            assert!(!mode.label().is_empty());
        }
    }

    fn render_to_text(state: &ModelBrowserState, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                render_browser(state, area, f.buffer_mut());
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let mut s = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                s.push_str(buf[(x, y)].symbol());
            }
        }
        s
    }

    #[test]
    fn search_box_echoes_the_query() {
        let mut state =
            ModelBrowserState::new(vec![row_with("claude-haiku", "Anthropic", ModelTier::Fast)]);
        state.facets.text = "haik".into();
        state.recompute_filtered();

        let line = bottom_hint_line(&state);
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.contains("haik"), "query must be echoed: {text:?}");
        assert!(
            text.contains("1 match"),
            "match count must be reported: {text:?}"
        );
    }

    #[test]
    fn empty_state_explains_a_query_with_no_matches() {
        let mut state =
            ModelBrowserState::new(vec![row_with("claude-haiku", "Anthropic", ModelTier::Fast)]);
        state.facets.text = "gpt".into();
        state.recompute_filtered();
        assert!(state.filtered.is_empty(), "fixture must not match");

        let text = render_to_text(&state, 120, 12);
        assert!(
            text.contains("No models match"),
            "empty state must say what happened: {text:?}"
        );
        assert!(
            text.contains("gpt"),
            "empty state must name the query: {text:?}"
        );
    }

    #[test]
    fn long_queries_keep_recovery_visible_after_resize() {
        let mut state = ModelBrowserState::new(vec![row_with("alpha", "X", ModelTier::Fast)]);
        state.facets.text = "missing".repeat(80);
        state.recompute_filtered();
        for (width, height) in [(12, 1), (24, 2), (32, 3), (80, 8)] {
            assert!(render_to_text(&state, width, height).contains("Esc"));
        }
    }

    #[test]
    fn empty_state_without_a_query_points_at_the_filters() {
        let mut state =
            ModelBrowserState::new(vec![row_with("claude-haiku", "Anthropic", ModelTier::Fast)]);
        state.facets.providers.insert("OpenAI".into());
        state.recompute_filtered();
        assert!(state.filtered.is_empty());

        let text = render_to_text(&state, 120, 12);
        assert!(text.contains("active filters"), "{text:?}");
        assert!(text.contains("Esc"), "{text:?}");
    }

    #[test]
    fn matched_characters_stay_visible_in_a_narrow_column() {
        // The matched substring sits at the end of a name longer than the
        // column, so the rendered row must slide its window to show it.
        let mut state = ModelBrowserState::new(vec![row_with(
            "openrouter/anthropic/claude-sonnet-4.5",
            "OpenRouter",
            ModelTier::Premium,
        )]);
        state.facets.text = "sonnet".into();
        state.recompute_filtered();

        let text = render_to_text(&state, 60, 10);
        assert!(
            text.contains("sonnet"),
            "match must not be clipped away: {text:?}"
        );
    }
}
