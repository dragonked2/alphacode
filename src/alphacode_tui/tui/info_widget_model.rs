use super::text::{truncate_chars, truncate_smart};
use super::{AuthMethod, InfoWidgetData};
use crate::alphacode_tui::tui::color_support::rgb;
use ratatui::prelude::*;

pub(super) fn render_model_widget(data: &InfoWidgetData, inner: Rect) -> Vec<Line<'static>> {
    let Some(model) = &data.model else {
        return Vec::new();
    };

    let mut lines: Vec<Line> = Vec::new();

    let short_name = crate::alphacode_tui::tui::session_facts::pretty_model(model);
    let max_len = inner.width.saturating_sub(2) as usize;

    // Model name with contextual icon based on provider
    let (model_icon, model_color) = match data.provider_name.as_deref() {
        Some("anthropic") | Some("claude") => ("\u{25c6} ", rgb(255, 168, 128)),
        Some("openai") | Some("codex") => ("\u{25c8} ", rgb(108, 218, 188)),
        Some("gemini") => ("\u{25c7} ", rgb(108, 188, 255)),
        Some("openrouter") => ("\u{29bf} ", rgb(180, 160, 255)),
        Some("copilot") => ("\u{25cf} ", rgb(110, 200, 140)),
        _ => ("\u{26a1} ", rgb(148, 188, 255)),
    };

    let mut spans = vec![
        Span::styled(model_icon, Style::default().fg(model_color)),
        Span::styled(
            truncate_smart(&short_name, max_len.saturating_sub(2)),
            Style::default()
                .fg(rgb(125, 195, 255))
                .add_modifier(ratatui::style::Modifier::BOLD),
        ),
    ];

    append_model_runtime_metadata(&mut spans, data);

    lines.push(Line::from(spans));

    if data.session_count.is_some() || data.session_name.is_some() {
        let mut parts = Vec::new();

        if let Some(sessions) = data.session_count {
            parts.push(format!(
                "{} session{}",
                sessions,
                if sessions == 1 { "" } else { "s" }
            ));
        }

        if let Some(name) = data.session_name.as_deref()
            && !name.trim().is_empty()
        {
            parts.push(name.to_string());
        }

        if !parts.is_empty() {
            let detail = truncate_smart(&parts.join(" · "), max_len.saturating_sub(2));
            lines.push(Line::from(vec![Span::styled(
                detail,
                Style::default().fg(rgb(140, 140, 150)),
            )]));
        }
    }

    // Current working directory.
    if let Some(dir) = data
        .working_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let display = home_relative_dir(dir);
        let mut dir_spans = vec![
            Span::styled("\u{250c} ", Style::default().fg(rgb(148, 188, 255))),
            Span::styled(
                truncate_smart(&display, max_len.saturating_sub(2)),
                Style::default().fg(rgb(138, 148, 168)),
            ),
        ];
        if let Some(branch) = data
            .git_info
            .as_ref()
            .map(|g| g.branch.trim())
            .filter(|b| !b.is_empty())
        {
            dir_spans.push(Span::styled(
                format!("  \u{2442} {}", truncate_chars(branch, 24)),
                Style::default().fg(rgb(108, 198, 118)),
            ));
        }
        lines.push(Line::from(dir_spans));
    }

    if let Some(cost_line) = alphacloud_cost_line(data) {
        lines.push(cost_line);
    }

    if let Some(provider) = data
        .provider_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let mut provider_spans = vec![
            Span::styled("☁ ", Style::default().fg(rgb(140, 180, 255))),
            Span::styled(
                provider.to_lowercase(),
                Style::default().fg(rgb(140, 180, 255)),
            ),
        ];
        if let Some(upstream) = data.upstream_provider.as_deref().map(str::trim)
            && !upstream.is_empty()
        {
            provider_spans.push(Span::styled(
                " -> ",
                Style::default().fg(rgb(100, 100, 110)),
            ));
            provider_spans.push(Span::styled(
                upstream.to_string(),
                Style::default().fg(rgb(220, 190, 120)),
            ));
        }
        lines.push(Line::from(provider_spans));
    }

    if let Some(connection) = data
        .connection_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(Line::from(vec![
            Span::styled("↔ ", Style::default().fg(rgb(140, 180, 255))),
            Span::styled(
                connection.to_lowercase(),
                Style::default().fg(rgb(140, 180, 255)),
            ),
        ]));
    }

    if data.auth_method != AuthMethod::Unknown {
        let (icon, label, color) = match data.auth_method {
            AuthMethod::ApiKey => ("🔑", "API Key", rgb(180, 180, 190)),
            AuthMethod::AnthropicOAuth => ("🔐", "OAuth", rgb(255, 160, 100)),
            AuthMethod::AnthropicApiKey => ("🔑", "API Key", rgb(180, 180, 190)),
            AuthMethod::OpenAIOAuth => ("🔐", "OAuth", rgb(100, 200, 180)),
            AuthMethod::OpenAIApiKey => ("🔑", "API Key", rgb(180, 180, 190)),
            AuthMethod::OpenRouterApiKey => ("🔑", "API Key", rgb(140, 180, 255)),
            AuthMethod::OpenCodeApiKey => ("🔑", "API Key", rgb(140, 180, 255)),
            AuthMethod::CopilotOAuth => ("🔐", "OAuth", rgb(110, 200, 140)),
            AuthMethod::GeminiOAuth => ("🔐", "OAuth", rgb(120, 190, 255)),
            AuthMethod::Unknown => ("❓", "Unknown", rgb(160, 160, 170)),
        };

        if let Some(ref upstream) = data.upstream_provider {
            lines.push(Line::from(vec![
                Span::styled(format!("{} ", icon), Style::default().fg(color)),
                Span::styled(label, Style::default().fg(rgb(140, 140, 150))),
                Span::styled(" via ", Style::default().fg(rgb(100, 100, 110))),
                Span::styled(upstream.clone(), Style::default().fg(rgb(200, 180, 100))),
            ]));
        } else {
            lines.push(Line::from(vec![
                Span::styled(format!("{} ", icon), Style::default().fg(color)),
                Span::styled(label, Style::default().fg(rgb(140, 140, 150))),
            ]));
        }
    }

    if let Some(tps) = data.tokens_per_second
        && tps.is_finite()
        && tps > 0.1
    {
        let marker = if data.tokens_per_second_estimated {
            "~"
        } else {
            ""
        };
        lines.push(Line::from(Span::styled(
            format!("avg {marker}{tps:.1} tok/s"),
            Style::default().fg(rgb(140, 140, 150)),
        )));
    }

    lines
}

#[cfg(test)]
pub(super) fn render_model_info(data: &InfoWidgetData, inner: Rect) -> Vec<Line<'static>> {
    let Some(model) = &data.model else {
        return Vec::new();
    };

    let short_name = crate::alphacode_tui::tui::session_facts::pretty_model(model);
    let max_len = inner.width.saturating_sub(2) as usize;

    let model_display = if short_name.chars().count() > max_len {
        format!(
            "{}...",
            truncate_chars(&short_name, max_len.saturating_sub(3))
        )
    } else {
        short_name
    };
    let mut spans = vec![
        Span::styled("✎ ", Style::default().fg(rgb(140, 180, 255))),
        Span::styled(
            model_display,
            Style::default().fg(rgb(220, 170, 255)).bold(),
        ),
    ];

    append_model_runtime_metadata(&mut spans, data);

    if let Some(mode) = &data.native_compaction_mode {
        let label = if let Some(tokens) = data.native_compaction_threshold_tokens {
            format!("native {} @ {}k", mode, tokens / 1000)
        } else {
            format!("native {}", mode)
        };
        spans.push(Span::styled(" ", Style::default()));
        spans.push(Span::styled(label, Style::default().fg(rgb(120, 210, 230))));
    }

    let mut lines = vec![Line::from(spans)];

    let has_provider = data
        .provider_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some();
    let has_auth = data.auth_method != AuthMethod::Unknown;

    if has_provider || has_auth {
        let mut detail_spans: Vec<Span> = Vec::new();

        if let Some(provider) = data
            .provider_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            detail_spans.push(Span::styled(
                provider.to_lowercase(),
                Style::default().fg(rgb(100, 200, 180)),
            ));
        }

        if has_auth {
            let (icon, label, _color) = match data.auth_method {
                AuthMethod::ApiKey => ("🔑", "API Key", rgb(180, 180, 190)),
                AuthMethod::AnthropicOAuth => ("🔐", "OAuth", rgb(255, 160, 100)),
                AuthMethod::AnthropicApiKey => ("🔑", "API Key", rgb(180, 180, 190)),
                AuthMethod::OpenAIOAuth => ("🔐", "OAuth", rgb(100, 200, 180)),
                AuthMethod::OpenAIApiKey => ("🔑", "API Key", rgb(180, 180, 190)),
                AuthMethod::OpenRouterApiKey => ("🔑", "API Key", rgb(140, 180, 255)),
                AuthMethod::OpenCodeApiKey => ("🔑", "API Key", rgb(140, 180, 255)),
                AuthMethod::CopilotOAuth => ("🔐", "OAuth", rgb(110, 200, 140)),
                AuthMethod::GeminiOAuth => ("🔐", "OAuth", rgb(120, 190, 255)),
                AuthMethod::Unknown => ("❓", "Unknown", rgb(160, 160, 170)),
            };
            if !detail_spans.is_empty() {
                detail_spans.push(Span::styled(" · ", Style::default().fg(rgb(70, 70, 80))));
            }
            detail_spans.push(Span::styled(
                format!("{} {}", icon, label),
                Style::default().fg(rgb(160, 160, 170)),
            ));
        }

        if !detail_spans.is_empty() {
            lines.push(Line::from(detail_spans));
        }
    }

    if data.session_count.is_some() || data.session_name.is_some() {
        let mut parts = Vec::new();

        if let Some(sessions) = data.session_count {
            parts.push(format!(
                "{} session{}",
                sessions,
                if sessions == 1 { "" } else { "s" }
            ));
        }

        if let Some(name) = data.session_name.as_deref()
            && !name.trim().is_empty()
        {
            parts.push(name.to_string());
        }

        if !parts.is_empty() {
            let detail = truncate_smart(&parts.join(" · "), max_len.saturating_sub(2));
            lines.push(Line::from(vec![Span::styled(
                detail,
                Style::default().fg(rgb(140, 140, 150)),
            )]));
        }
    }

    lines
}

#[allow(dead_code)] // Retained for status-bar model rendering; currently unused after a layout change.
pub(crate) fn shorten_model_name(model: &str) -> String {
    if let Some(name) =
        crate::alphacode_app_core::agent::free_pool_rotation::canonical_model_display_name(model)
    {
        return name.to_string();
    }
    let model = if model.contains('/') {
        let stem = model.rsplit('/').next().unwrap_or(model);
        stem.strip_suffix(".gguf")
            .unwrap_or(stem)
            .strip_suffix(".bin")
            .unwrap_or(stem)
    } else {
        model
    };
    if model.contains("claude") {
        if model.contains("opus-4-5") || model.contains("opus-4.5") {
            return "opus-4.5".to_string();
        }
        if model.contains("sonnet-4") {
            return "sonnet-4".to_string();
        }
        if model.contains("sonnet-3-5") || model.contains("sonnet-3.5") {
            return "sonnet-3.5".to_string();
        }
        if model.contains("haiku") {
            return "haiku".to_string();
        }
        if let Some(idx) = model.find("claude-") {
            let rest = &model[idx + 7..];
            if let Some(end) = rest.find('-') {
                return rest[..end].to_string();
            }
        }
    }

    if model.contains("gpt")
        && let Some(start) = model.find("gpt-")
    {
        let rest = &model[start..];
        let parts: Vec<&str> = rest.splitn(3, '-').collect();
        if parts.len() >= 2 {
            return format!("{}-{}", parts[0], parts[1]);
        }
    }

    if model.len() > 15 {
        format!("{}…", crate::util::truncate_str(model, 14))
    } else {
        model.to_string()
    }
}

fn append_model_runtime_metadata(spans: &mut Vec<Span<'static>>, data: &InfoWidgetData) {
    if let Some(effort) = data
        .reasoning_effort
        .as_deref()
        .and_then(short_reasoning_effort)
    {
        spans.push(Span::styled(" ", Style::default()));
        spans.push(Span::styled(
            format!("({effort})"),
            Style::default().fg(rgb(255, 200, 100)),
        ));
    }

    if let Some(tier) = data.service_tier.as_deref().and_then(short_service_tier) {
        spans.push(Span::styled(" ", Style::default()));
        spans.push(Span::styled(
            format!("[{tier}]"),
            Style::default().fg(rgb(200, 140, 255)).bold(),
        ));
    }
}

fn short_reasoning_effort(effort: &str) -> Option<&str> {
    let effort = effort.trim();
    if effort.is_empty() {
        return None;
    }
    Some(match effort {
        "max" => "max",
        "xhigh" => "xhi",
        "high" => "hi",
        "medium" => "med",
        "swarm" => "swarm",
        "swarm-deep" => "swarm+",
        other => other,
    })
}

fn short_service_tier(service_tier: &str) -> Option<&str> {
    let service_tier = service_tier.trim();
    if service_tier.is_empty() || service_tier == "off" || service_tier == "default" {
        return None;
    }
    Some(match service_tier {
        "priority" => "fast",
        "flex" => "flex",
        other => other,
    })
}

/// Render a directory path home-relative (e.g. `/home/me/x` -> `~/x`).
fn home_relative_dir(path: &str) -> String {
    crate::alphacode_tui::tui::session_facts::dir_label(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_tui::tui::info_widget::InfoWidgetData;

    fn data() -> InfoWidgetData {
        InfoWidgetData {
            session_version: None,
            todos: Vec::new(),
            todo_goals: Vec::new(),
            todos_are_swarm_plan: false,
            context_info: None,
            context_info_stale: false,
            context_limit: None,
            model: Some("gpt-5-codex".to_string()),
            reasoning_effort: Some("high".to_string()),
            service_tier: Some("priority".to_string()),
            native_compaction_mode: None,
            native_compaction_threshold_tokens: None,
            session_count: None,
            session_name: None,
            session_title: None,
            goal: None,
            working_dir: None,
            client_count: None,
            memory_info: None,
            swarm_info: None,
            background_info: None,
            usage_info: None,
            tokens_per_second: None,
            tokens_per_second_estimated: false,
            provider_name: None,
            auth_method: crate::alphacode_tui::tui::info_widget::AuthMethod::Unknown,
            upstream_provider: None,
            connection_type: None,
            diagrams: Vec::new(),
            workspace_rows: Vec::new(),
            workspace_animation_tick: 0,
            ambient_info: None,
            observed_context_tokens: None,
            cache_hit_info: None,
            compaction_info: None,
            is_compacting: false,
            git_info: None,
        }
    }

    fn first_line_text(lines: Vec<Line<'static>>) -> String {
        lines
            .into_iter()
            .next()
            .expect("first model line")
            .spans
            .into_iter()
            .map(|span| span.content.into_owned())
            .collect::<String>()
    }

    #[test]
    fn low_and_disabled_effort_remain_visible() {
        assert_eq!(short_reasoning_effort("low"), Some("low"));
        assert_eq!(short_reasoning_effort("none"), Some("none"));
        assert_eq!(short_reasoning_effort("  "), None);
    }

    #[test]
    fn model_widget_and_overview_show_same_runtime_metadata() {
        let rect = Rect::new(0, 0, 40, 8);
        let data = data();

        let independent = first_line_text(render_model_widget(&data, rect));
        let overview = first_line_text(render_model_info(&data, rect));

        assert!(independent.contains("(hi)"));
        assert!(independent.contains("[fast]"));
        assert!(overview.contains("(hi)"));
        assert!(overview.contains("[fast]"));
    }
}

/// Live AlphaCloud spend line, shown only while the active model belongs to
/// the AlphaCloud pool. Rendered from the local ledger on every frame.
fn alphacloud_cost_line(data: &InfoWidgetData) -> Option<Line<'static>> {
    let model = data.model.as_deref()?;
    crate::alphacode_app_core::agent::free_pool_rotation::free_pool_display_name(model)?;
    let (tokens, cost) = crate::usage_ledger::alphacloud_pool_totals();
    Some(Line::from(vec![
        Span::styled("$ ", Style::default().fg(rgb(120, 220, 140))),
        Span::styled(
            format!(
                "{:.2} · {} tokens · ${}/1M",
                cost,
                crate::usage_ledger::format_count(tokens),
                crate::usage_ledger::ALPHACLOUD_USD_PER_MTOK
            ),
            Style::default().fg(rgb(138, 148, 168)),
        ),
    ]))
}
