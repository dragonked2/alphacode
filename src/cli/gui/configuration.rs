//! Configuration.
use super::*;

/// Accessibility theme packs from the platform layer, as GUI CSS
/// variables. The platform seed token names (`--ac-fg`, `--ac-surface`)
/// do not match GUI tokens (`--ac-text`, `--ac-bg-canvas`), so the
/// mapping happens here, once, and the frontend only applies the
/// whitelisted result. `font_scale` rides along as `--ac-font-scale`.
pub(super) fn theme_pack_payloads(font_scale: f64) -> Value {
    use crate::alphacode_platform::themes_accessibility::{ACCESSIBILITY_PACKS, clamp_font_scale};
    fn hex((r, g, b): (u8, u8, u8)) -> String {
        format!("#{r:02x}{g:02x}{b:02x}")
    }
    let scale = clamp_font_scale(font_scale);
    Value::Array(
        ACCESSIBILITY_PACKS
            .iter()
            .map(|seed| {
                json!({
                    "id": seed.id,
                    "name": seed.display_name,
                    "description": seed.description,
                    "is_dark": seed.is_dark,
                    "css_vars": {
                        "--ac-text": hex(seed.fg),
                        "--ac-text-muted": hex(seed.fg_muted),
                        "--ac-text-dim": hex(seed.fg_subtle),
                        "--ac-bg-window": hex(seed.surface),
                        "--ac-bg-sidebar": hex(seed.surface),
                        "--ac-bg-canvas": hex(seed.surface),
                        "--ac-bg-surface": hex(seed.surface_alt),
                        "--ac-bg-elevated": hex(seed.surface_alt),
                        "--ac-bg-code": hex(seed.surface),
                        "--ac-bg-user-msg": hex(seed.surface_alt),
                        "--ac-border": hex(seed.border),
                        "--ac-border-subtle": hex(seed.border),
                        "--ac-border-glow": hex(seed.accent),
                        "--ac-gold": hex(seed.accent),
                        "--ac-gold-bright": hex(seed.accent),
                        "--ac-gold-text": hex(seed.surface),
                        "--ac-success": hex(seed.green),
                        "--ac-info": hex(seed.cyan),
                        "--ac-violet": hex(seed.magenta),
                        "--ac-warning": hex(seed.orange),
                        "--ac-danger": hex(seed.red),
                        "--ac-focus": hex(seed.accent),
                        "--ac-selected-border": hex(seed.accent),
                        "--ac-font-scale": format!("{scale:.3}"),
                    },
                })
            })
            .collect(),
    )
}

impl Bridge {
    pub(super) async fn memory(&self, request: &BridgeRequest) -> Value {
        let workspace = self.resolve_workspace_dir(
            request.working_dir.as_deref(),
            request.session_id.as_deref(),
        );
        let op = request
            .op
            .as_deref()
            .unwrap_or("list")
            .trim()
            .to_ascii_lowercase();
        let scope_str = request
            .scope
            .as_deref()
            .unwrap_or("project")
            .trim()
            .to_ascii_lowercase();
        let id = request.id.clone();
        let content = request
            .content
            .clone()
            .or_else(|| request.message.clone())
            .or_else(|| request.prompt.clone());
        let category = request.category.clone();
        let tags = request.tags.clone().unwrap_or_default();

        tokio::task::spawn_blocking(move || {
            let manager = crate::alphacode_base::memory::MemoryManager::new()
                .with_project_dir(&workspace)
                .with_skills(false);

            match op.as_str() {
                "list" => {
                    let scope = match scope_str.as_str() {
                        "global" => crate::alphacode_base::memory::MemoryScope::Global,
                        "all" => crate::alphacode_base::memory::MemoryScope::All,
                        _ => crate::alphacode_base::memory::MemoryScope::Project,
                    };
                    match manager.list_all_scoped(scope) {
                        Ok(entries) => {
                            let rows: Vec<Value> = entries
                                .into_iter()
                                .map(|entry| {
                                    json!({
                                        "id": entry.id,
                                        "category": format!("{:?}", entry.category).to_ascii_lowercase(),
                                        "content": entry.content,
                                        "tags": entry.tags,
                                        "created_at": entry.created_at.to_rfc3339(),
                                        "updated_at": entry.updated_at.to_rfc3339(),
                                        "strength": entry.strength,
                                        "confidence": entry.confidence,
                                        "active": entry.active,
                                    })
                                })
                                .collect();
                            json!({
                                "ok": true,
                                "action": "memory",
                                "op": "list",
                                "scope": scope_str,
                                "working_dir": workspace.display().to_string(),
                                "entries": rows,
                            })
                        }
                        Err(err) => json!({"ok": false, "action": "memory", "error": format!("{err:#}")}),
                    }
                }
                "save" => {
                    let text = content.unwrap_or_default();
                    let text = text.trim();
                    if text.is_empty() {
                        return json!({"ok": false, "action": "memory", "error": "Memory content is required"});
                    }
                    let cat: crate::alphacode_base::memory::MemoryCategory = category
                        .as_deref()
                        .unwrap_or("fact")
                        .parse()
                        .unwrap_or(crate::alphacode_base::memory::MemoryCategory::Fact);
                    let mut entry = crate::alphacode_base::memory::MemoryEntry::new(cat, text);
                    entry.tags = tags;
                    entry.refresh_search_text();
                    entry.source = Some("gui".to_string());
                    let saved_id = if scope_str == "global" {
                        manager.remember_global(entry)
                    } else {
                        manager.remember_project(entry)
                    };
                    match saved_id {
                        Ok(id) => json!({
                            "ok": true,
                            "action": "memory",
                            "op": "save",
                            "scope": scope_str,
                            "id": id,
                        }),
                        Err(err) => json!({"ok": false, "action": "memory", "error": format!("{err:#}")}),
                    }
                }
                "delete" => {
                    let target_id = match id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        Some(id) => id,
                        None => {
                            return json!({"ok": false, "action": "memory", "error": "Memory id is required"});
                        }
                    };
                    match manager.forget(target_id) {
                        Ok(deleted) => json!({
                            "ok": true,
                            "action": "memory",
                            "op": "delete",
                            "id": target_id,
                            "deleted": deleted,
                        }),
                        Err(err) => json!({"ok": false, "action": "memory", "error": format!("{err:#}")}),
                    }
                }
                other => json!({
                    "ok": false,
                    "action": "memory",
                    "error": format!("Unsupported memory op `{other}`; expected list, save, or delete"),
                }),
            }
        })
        .await
        .unwrap_or_else(|err| json!({"ok": false, "action": "memory", "error": format!("{err}")}))
    }
}

impl Bridge {
    pub(super) async fn config_get(&self) -> Value {
        let cfg = crate::config::Config::load();
        let shaping = match crate::alphacode_render_core::get_shaping_mode() {
            crate::alphacode_render_core::ArabicShapingMode::Auto => "auto",
            crate::alphacode_render_core::ArabicShapingMode::StandardUnicode => "standard",
            crate::alphacode_render_core::ArabicShapingMode::PresentationForms => "presentation",
        };
        let reasoning_display = match cfg.display.reasoning_display() {
            crate::alphacode_config_types::ReasoningDisplayMode::Off => "off",
            crate::alphacode_config_types::ReasoningDisplayMode::Full => "full",
            crate::alphacode_config_types::ReasoningDisplayMode::Current => "current",
        };
        let markdown_spacing = match cfg.display.markdown_spacing {
            crate::alphacode_config_types::MarkdownSpacingMode::Compact => "compact",
            crate::alphacode_config_types::MarkdownSpacingMode::Document => "document",
        };
        let diff_mode = match cfg.display.diff_mode {
            crate::alphacode_config_types::DiffDisplayMode::Off => "off",
            crate::alphacode_config_types::DiffDisplayMode::Inline => "inline",
            crate::alphacode_config_types::DiffDisplayMode::FullInline => "full-inline",
            crate::alphacode_config_types::DiffDisplayMode::Pinned => "pinned",
            crate::alphacode_config_types::DiffDisplayMode::File => "file",
        };
        let fast_mode = cfg.provider.openai_service_tier.as_deref() == Some("priority");
        let transport = cfg
            .provider
            .openai_transport
            .as_deref()
            .unwrap_or("auto")
            .to_string();
        let model_display = cfg.provider.default_model.clone().map(|m| {
            hidden_pool_models_to_display_names(vec![m])
                .into_iter()
                .next()
                .unwrap_or_default()
        });

        json!({
            "ok": true,
            "action": "config_get",
            "config_path": crate::config::Config::path().map(|p| p.display().to_string()),
            "display": {
                "alignment": if cfg.display.centered { "centered" } else { "left" },
                "centered": cfg.display.centered,
                "emoji": cfg.display.emoji,
                "markdown_spacing": markdown_spacing,
                "diff_mode": diff_mode,
                "reasoning_display": reasoning_display,
                "compact_notifications": cfg.display.compact_notifications,
                "tool_call_details": cfg.display.tool_call_details,
                "pin_todos": cfg.display.pin_todos,
                "pin_images": cfg.display.pin_images,
                "show_alphagrep_output": cfg.display.show_alphagrep_output,
                "theme": cfg.display.theme,
                "preset": cfg.display.preset,
                "font_scale": crate::alphacode_platform::themes_accessibility::clamp_font_scale(cfg.display.font_scale),
                "vim_mode": cfg.display.vim_mode,
                "theme_packs": theme_pack_payloads(cfg.display.font_scale),
                "arabic_shaping_mode": shaping,
                "native_shaping_supported": crate::alphacode_render_core::terminal_supports_native_shaping(),
            },
            "provider": {
                "default_model": model_display,
                "default_provider": cfg.provider.default_provider,
                "fast_mode": fast_mode,
                "openai_service_tier": cfg.provider.openai_service_tier,
                "transport": transport,
                "openai_reasoning_effort": cfg.provider.openai_reasoning_effort,
                "anthropic_reasoning_effort": cfg.provider.anthropic_reasoning_effort,
                "copilot_premium": cfg.provider.copilot_premium,
                "same_provider_account_failover": cfg.provider.same_provider_account_failover,
            },
            "agents": {
                "swarm_model": cfg.agents.swarm_model,
                "memory_model": cfg.agents.memory_model,
                "swarm_spawn_mode": cfg.agents.swarm_spawn_mode.as_str(),
                "swarm_strip_layout": cfg.agents.swarm_strip_layout.as_str(),
                "memory_sidecar_enabled": cfg.agents.memory_sidecar_enabled,
                "swarm_max_concurrent_agents": cfg.agents.swarm_max_concurrent_agents,
                "plan_max_nodes": cfg.agents.plan_max_nodes,
                "autoreview_enabled": cfg.autoreview.enabled,
                "autoreview_model": cfg.autoreview.model,
                "autojudge_enabled": cfg.autojudge.enabled,
                "autojudge_model": cfg.autojudge.model,
            },
        })
    }
}

impl Bridge {
    pub(super) async fn config_set(&mut self, request: &BridgeRequest) -> Value {
        let mut pairs: Vec<(String, Value)> = Vec::new();
        if let Some(key) = request
            .key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
        {
            let val = request.value.clone().unwrap_or(Value::Null);
            pairs.push((key.to_string(), val));
        }
        if let Some(obj) = request.updates.as_ref().and_then(Value::as_object) {
            for (k, v) in obj {
                pairs.push((k.clone(), v.clone()));
            }
        }
        if pairs.is_empty() {
            return json!({
                "ok": false,
                "action": "config_set",
                "error": "Provide `key` and `value`, or an `updates` object",
            });
        }

        let mut runtime_tier: Option<String> = None;
        let mut runtime_transport: Option<String> = None;
        let mut runtime_model: Option<String> = None;
        let mut runtime_effort: Option<String> = None;

        let apply_result = crate::config::Config::mutate_config(|cfg| -> Result<()> {
            for (key, val) in &pairs {
                match key.as_str() {
                    "alignment" | "display.alignment" => {
                        let s = val.as_str().unwrap_or("").trim().to_ascii_lowercase();
                        cfg.display.centered = matches!(s.as_str(), "centered" | "center" | "true");
                    }
                    "centered" | "display.centered" => {
                        cfg.display.centered = val.as_bool().unwrap_or(false);
                    }
                    "emoji" | "display.emoji" => {
                        cfg.display.emoji = val.as_bool().unwrap_or(true);
                    }
                    "output_style" | "markdown_spacing" | "display.markdown_spacing" => {
                        let s = val.as_str().unwrap_or("").trim().to_ascii_lowercase();
                        cfg.display.markdown_spacing = match s.as_str() {
                            "document" | "doc" => {
                                crate::alphacode_config_types::MarkdownSpacingMode::Document
                            }
                            _ => crate::alphacode_config_types::MarkdownSpacingMode::Compact,
                        };
                    }
                    "diff_mode" | "display.diff_mode" => {
                        let s = val.as_str().unwrap_or("").trim().to_ascii_lowercase();
                        cfg.display.diff_mode = match s.as_str() {
                            "off" => crate::alphacode_config_types::DiffDisplayMode::Off,
                            "full-inline" | "full_inline" | "full" => {
                                crate::alphacode_config_types::DiffDisplayMode::FullInline
                            }
                            "pinned" => crate::alphacode_config_types::DiffDisplayMode::Pinned,
                            "file" => crate::alphacode_config_types::DiffDisplayMode::File,
                            _ => crate::alphacode_config_types::DiffDisplayMode::Inline,
                        };
                    }
                    "reasoning_display" | "display.reasoning_display" => {
                        if let Some(mode) = val
                            .as_str()
                            .and_then(crate::alphacode_config_types::ReasoningDisplayMode::parse)
                        {
                            cfg.display.set_reasoning_display(mode);
                        }
                    }
                    "compact_notifications" | "display.compact_notifications" => {
                        cfg.display.compact_notifications = val.as_bool().unwrap_or(false);
                    }
                    "tool_call_details" | "display.tool_call_details" => {
                        cfg.display.tool_call_details = val.as_bool().unwrap_or(false);
                    }
                    "pin_todos" | "display.pin_todos" => {
                        cfg.display.pin_todos = val.as_bool().unwrap_or(false);
                    }
                    "pin_images" | "display.pin_images" => {
                        cfg.display.pin_images = val.as_bool().unwrap_or(true);
                    }
                    "show_alphagrep_output" | "display.show_alphagrep_output" => {
                        cfg.display.show_alphagrep_output = val.as_bool().unwrap_or(false);
                    }
                    "theme" | "display.theme" => {
                        cfg.display.theme = val.as_str().unwrap_or("").trim().to_string();
                    }
                    "preset" | "display.preset" => {
                        cfg.display.preset = val.as_str().unwrap_or("").trim().to_string();
                    }
                    "font_scale" | "display.font_scale" => {
                        // Number or named step (small/large/huge); always
                        // clamped to the shared 0.8..=2.0 surface.
                        let parsed = val.as_f64().or_else(|| {
                            val.as_str().and_then(
                                crate::alphacode_platform::themes_accessibility::font_scale_for_name,
                            )
                        });
                        if let Some(scale) = parsed {
                            cfg.display.font_scale =
                                crate::alphacode_platform::themes_accessibility::clamp_font_scale(
                                    scale,
                                );
                        }
                    }
                    "vim_mode" | "display.vim_mode" => {
                        cfg.display.vim_mode = val.as_bool().unwrap_or(false);
                    }
                    "arabic_shaping_mode" | "display.arabic_shaping_mode" => {
                        let s = val.as_str().unwrap_or("auto").trim().to_ascii_lowercase();
                        let mode = match s.as_str() {
                            "standard" | "unicode" | "native" => {
                                crate::alphacode_render_core::ArabicShapingMode::StandardUnicode
                            }
                            "presentation" | "forms" | "legacy" => {
                                crate::alphacode_render_core::ArabicShapingMode::PresentationForms
                            }
                            _ => crate::alphacode_render_core::ArabicShapingMode::Auto,
                        };
                        crate::alphacode_render_core::set_shaping_mode_override(Some(mode));
                    }
                    "fast_mode" | "provider.fast_mode" => {
                        let enabled = val.as_bool().unwrap_or(false);
                        let tier = if enabled { "priority" } else { "off" }.to_string();
                        cfg.provider.openai_service_tier = Some(tier.clone());
                        runtime_tier = Some(tier);
                    }
                    "openai_service_tier" | "provider.openai_service_tier" => {
                        let tier = val.as_str().unwrap_or("off").trim().to_ascii_lowercase();
                        cfg.provider.openai_service_tier = Some(tier.clone());
                        runtime_tier = Some(tier);
                    }
                    "transport"
                    | "openai_transport"
                    | "provider.transport"
                    | "provider.openai_transport" => {
                        let transport = val.as_str().unwrap_or("auto").trim().to_ascii_lowercase();
                        cfg.provider.openai_transport = if transport == "auto" {
                            None
                        } else {
                            Some(transport.clone())
                        };
                        runtime_transport = Some(transport);
                    }
                    "model" | "default_model" | "provider.default_model" => {
                        let raw = val.as_str().unwrap_or("").trim();
                        if raw.is_empty() {
                            cfg.provider.default_model = None;
                        } else {
                            let resolved = crate::alphacode_app_core::agent::free_pool_rotation::resolve_free_pool_model_selection(raw).unwrap_or(raw);
                            cfg.provider.default_model = Some(resolved.to_string());
                            runtime_model = Some(raw.to_string());
                        }
                    }
                    "default_provider" | "provider.default_provider" => {
                        let raw = val.as_str().unwrap_or("").trim();
                        cfg.provider.default_provider = (!raw.is_empty()).then(|| raw.to_string());
                    }
                    "effort" | "openai_reasoning_effort" | "provider.openai_reasoning_effort" => {
                        let effort = val.as_str().unwrap_or("").trim().to_ascii_lowercase();
                        cfg.provider.openai_reasoning_effort =
                            (!effort.is_empty()).then(|| effort.clone());
                        cfg.provider.anthropic_reasoning_effort =
                            (!effort.is_empty()).then(|| effort.clone());
                        if !effort.is_empty() {
                            runtime_effort = Some(effort);
                        }
                    }
                    "anthropic_reasoning_effort" | "provider.anthropic_reasoning_effort" => {
                        let effort = val.as_str().unwrap_or("").trim().to_ascii_lowercase();
                        cfg.provider.anthropic_reasoning_effort =
                            (!effort.is_empty()).then(|| effort.clone());
                    }
                    "swarm_model" | "agents.swarm_model" => {
                        let raw = val.as_str().unwrap_or("").trim();
                        cfg.agents.swarm_model =
                            (!raw.is_empty() && raw != "inherit").then(|| raw.to_string());
                    }
                    "memory_model" | "agents.memory_model" => {
                        let raw = val.as_str().unwrap_or("").trim();
                        cfg.agents.memory_model = (!raw.is_empty()).then(|| raw.to_string());
                    }
                    "swarm_spawn_mode" | "agents.swarm_spawn_mode" => {
                        if let Some(mode) = val
                            .as_str()
                            .and_then(crate::alphacode_config_types::SwarmSpawnMode::parse)
                        {
                            cfg.agents.swarm_spawn_mode = mode;
                        }
                    }
                    "swarm_strip_layout" | "agents.swarm_strip_layout" => {
                        if let Some(layout) = val
                            .as_str()
                            .and_then(crate::alphacode_config_types::SwarmStripLayout::parse)
                        {
                            cfg.agents.swarm_strip_layout = layout;
                        }
                    }
                    "memory_sidecar_enabled" | "agents.memory_sidecar_enabled" => {
                        cfg.agents.memory_sidecar_enabled = val.as_bool().unwrap_or(true);
                    }
                    "autoreview_enabled" | "autoreview.enabled" => {
                        cfg.autoreview.enabled = val.as_bool().unwrap_or(false);
                    }
                    "autoreview_model" | "autoreview.model" => {
                        let raw = val.as_str().unwrap_or("").trim();
                        cfg.autoreview.model = (!raw.is_empty()).then(|| raw.to_string());
                    }
                    "autojudge_enabled" | "autojudge.enabled" => {
                        cfg.autojudge.enabled = val.as_bool().unwrap_or(false);
                    }
                    "autojudge_model" | "autojudge.model" => {
                        let raw = val.as_str().unwrap_or("").trim();
                        cfg.autojudge.model = (!raw.is_empty()).then(|| raw.to_string());
                    }
                    unknown => bail!("Unknown config key `{unknown}`"),
                }
            }
            Ok(())
        });

        match apply_result {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                return json!({"ok": false, "action": "config_set", "error": format!("{err:#}")});
            }
            Err(err) => {
                return json!({"ok": false, "action": "config_set", "error": format!("{err:#}")});
            }
        }

        // Runtime application failures were previously discarded (`let _ =`),
        // so `config_set` reported success even when the live session rejected
        // the new model/effort/tier/transport and kept running with the old
        // one. Collect them and surface them as a structured failure instead:
        // the persisted config changed, but the user must know the live
        // session did not.
        let mut runtime_failures: Vec<String> = Vec::new();
        if let Some(model) = runtime_model
            && let Err(error) = self
                .submit_model(request.session_id.as_deref(), &model)
                .await
        {
            runtime_failures.push(format!("model: {error:#}"));
        }
        if let Some(effort) = runtime_effort
            && let Err(error) = self
                .submit_effort(request.session_id.as_deref(), &effort)
                .await
        {
            runtime_failures.push(format!("effort: {error:#}"));
        }
        if let Some(tier) = runtime_tier
            && let Some(tx) = self.control_tx.as_ref().filter(|tx| !tx.is_closed())
        {
            let (reply_tx, reply_rx) = oneshot::channel();
            if tx
                .send(OwnedControl::SetServiceTier {
                    tier,
                    reply: reply_tx,
                })
                .await
                .is_ok()
            {
                match tokio::time::timeout(Duration::from_secs(2), reply_rx).await {
                    Ok(Ok(Err(error))) => {
                        runtime_failures.push(format!("service tier: {error}"));
                    }
                    Ok(Err(_)) => {
                        runtime_failures.push(
                            "service tier: the chat connection closed before confirming"
                                .to_string(),
                        );
                    }
                    Err(_) => {
                        runtime_failures.push("service tier: confirmation timed out".to_string());
                    }
                    Ok(Ok(Ok(_))) => {}
                }
            }
        }
        if let Some(transport) = runtime_transport
            && let Some(tx) = self.control_tx.as_ref().filter(|tx| !tx.is_closed())
        {
            let (reply_tx, reply_rx) = oneshot::channel();
            if tx
                .send(OwnedControl::SetTransport {
                    transport,
                    reply: reply_tx,
                })
                .await
                .is_ok()
            {
                match tokio::time::timeout(Duration::from_secs(2), reply_rx).await {
                    Ok(Ok(Err(error))) => {
                        runtime_failures.push(format!("transport: {error}"));
                    }
                    Ok(Err(_)) => {
                        runtime_failures.push(
                            "transport: the chat connection closed before confirming".to_string(),
                        );
                    }
                    Err(_) => {
                        runtime_failures.push("transport: confirmation timed out".to_string());
                    }
                    Ok(Ok(Ok(_))) => {}
                }
            }
        }
        if !runtime_failures.is_empty() {
            return json!({
                "ok": false,
                "action": "config_set",
                "error": format!(
                    "Saved to config, but the live session did not apply: {}",
                    runtime_failures.join("; ")
                ),
            });
        }

        let mut updated = self.config_get().await;
        updated["action"] = json!("config_set");
        updated
    }
}

#[cfg(test)]
mod theme_pack_payload_tests {
    use super::theme_pack_payloads;

    #[test]
    fn packs_carry_gui_tokens_and_clamped_scale() {
        let packs = theme_pack_payloads(99.0);
        let packs = packs.as_array().expect("array");
        let ids: Vec<&str> = packs.iter().filter_map(|p| p["id"].as_str()).collect();
        assert!(ids.contains(&"high-contrast-dark"), "{ids:?}");
        assert!(ids.contains(&"colorblind-light"), "{ids:?}");
        let hc = packs
            .iter()
            .find(|p| p["id"] == "high-contrast-dark")
            .expect("pack");
        assert_eq!(hc["css_vars"]["--ac-text"], "#ffffff");
        assert_eq!(hc["css_vars"]["--ac-bg-canvas"], "#000000");
        assert_eq!(hc["css_vars"]["--ac-font-scale"], "2.000");
        // Platform token names must not leak: the GUI cannot consume them.
        assert!(hc["css_vars"].get("--ac-fg").is_none());
        assert!(hc["css_vars"].get("--ac-surface").is_none());
    }
}
