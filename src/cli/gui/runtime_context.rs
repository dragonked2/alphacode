//! Runtime context.
use super::*;

impl Bridge {
    pub(super) async fn refresh_runtime_context(&mut self, selected: Option<&str>) {
        let selected = selected.unwrap_or(OWN_CHAT);
        if self.runtime_for.as_deref() != Some(selected) {
            self.model.clear();
            self.provider.clear();
            self.models.clear();
            self.model_options.clear();
            self.effort.clear();
            self.efforts = None;
            self.runtime_available = false;
            // The catalog for the new selection is unknown until a probe
            // answers for it; the last good catalog is kept so a failed
            // probe can restore it instead of crying "unavailable".
            self.runtime_catalog_known = false;
            self.runtime_for = Some(selected.to_string());
            self.last_runtime_probe = None;
        }
        if self.is_owned_selected(Some(selected))
            && self
                .owned
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .session_id
                .is_none()
        {
            return;
        }
        let auth_epoch = provider_connections::auth_completed_epoch();
        // The daemon holds the agent lock during generation. Keep the last
        // successful catalog for this chat and auth epoch while it is busy.
        if self.runtime_available
            && auth_epoch == self.last_auth_epoch
            && self.is_owned_selected(Some(selected))
            && self.owned.lock().unwrap_or_else(|e| e.into_inner()).busy
        {
            return;
        }
        if self.last_runtime_probe.is_some_and(|(last, epoch)| {
            epoch == auth_epoch && last.elapsed() < Duration::from_secs(3)
        }) {
            return;
        }
        self.last_runtime_probe = Some((Instant::now(), auth_epoch));
        let action = if self.model.is_empty() {
            "model_state"
        } else if auth_epoch != self.last_auth_epoch {
            "refresh_auth"
        } else {
            "state"
        };
        let mut response = tokio::time::timeout(
            Duration::from_millis(1200),
            self.desktop_output(action, Some(selected), None),
        )
        .await;
        // A GUI update may attach to a daemon started by the previous release.
        if action == "model_state"
            && matches!(&response, Ok(Err(error)) if {
                let text = error.to_string().to_ascii_lowercase();
                text.contains("unsupported") || text.contains("unknown")
            })
        {
            response = tokio::time::timeout(
                Duration::from_millis(1200),
                self.desktop_output("state", Some(selected), None),
            )
            .await;
        }
        if let Some(value) = response.ok().and_then(Result::ok) {
            self.runtime_available = true;
            self.last_auth_epoch = auth_epoch;
            self.model = value
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            self.provider = value
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            self.effort = value
                .get("effort")
                .and_then(Value::as_str)
                // No stored effort is "Auto"; an explicit "none" is a real, different choice.
                .unwrap_or("auto")
                .to_string();
            self.efforts = value.get("efforts").and_then(Value::as_array).map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            });
            if self.is_owned_selected(Some(selected)) {
                let mut owned = self.owned.lock().unwrap_or_else(|error| error.into_inner());
                if let Some(saved) = value.get("saved").and_then(Value::as_bool) {
                    owned.saved = saved;
                }
                if value.get("title").is_some() {
                    owned.title = value
                        .get("title")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                }
            }
            self.models = value
                .get("models")
                .and_then(Value::as_array)
                .map(|models| {
                    models
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_else(|| vec![self.model.clone()]);
            self.model_options = value
                .get("model_options")
                .and_then(Value::as_array)
                .map(|choices| {
                    choices
                        .iter()
                        .filter_map(|choice| {
                            let id = choice.get("id")?.as_str()?;
                            if !self.models.iter().any(|model| model == id) {
                                return None;
                            }
                            let label = hidden_pool_models_to_display_names(vec![id.into()])
                                .into_iter()
                                .next()?;
                            let mut choice = choice.clone();
                            choice["id"] = json!(label);
                            if label != id {
                                choice.as_object_mut()?.remove("routes");
                            }
                            Some(choice)
                        })
                        .collect()
                })
                .unwrap_or_else(|| {
                    // An older daemon supplies no connection provenance for
                    // its full catalog. Offer only its active provider/model.
                    self.models
                        .retain(|model| model == &self.model && !self.provider.is_empty());
                    self.models
                        .iter()
                        .map(|id| json!({"id": id, "provider": self.provider}))
                        .collect()
                });
            enrich_model_options_badges(&mut self.model_options);
            self.runtime_catalog_known = true;
            let mapped_model =
                hidden_pool_models_to_display_names(vec![std::mem::take(&mut self.model)])
                    .into_iter()
                    .next()
                    .unwrap_or_default();
            self.model = mapped_model.clone();
            let mapped_models = hidden_pool_models_to_display_names(self.models.clone());
            self.last_good_catalog = Some(GoodCatalog {
                auth_epoch,
                model: mapped_model,
                provider: self.provider.clone(),
                effort: self.effort.clone(),
                efforts: self.efforts.clone(),
                models: mapped_models.clone(),
                model_options: self.model_options.clone(),
            });
        } else {
            self.restore_last_good_catalog(auth_epoch);
        }
        // The list and the *selected* model must use the same mapping. Mapping
        // only the list left the selected row showing the raw internal id the
        // user was never supposed to see, and the picker's fallback (which
        // re-adds the current model when the list omits it) then put that raw
        // id back at the top of the list.
        self.model = hidden_pool_models_to_display_names(vec![self.model.clone()])
            .into_iter()
            .next()
            .unwrap_or_default();
        self.models = hidden_pool_models_to_display_names(self.models.clone());
        self.models.retain(|model| {
            self.model_options
                .iter()
                .any(|choice| choice["id"].as_str() == Some(model.as_str()))
        });
    }

    /// Restore the last successfully probed catalog after a failed probe.
    /// A probe that errors or times out — classically because the daemon is
    /// busy running a turn, which is itself proof the model service works —
    /// must never downgrade a known-good catalog into "unavailable". The
    /// snapshot is only honoured for the auth epoch it was probed under.
    fn restore_last_good_catalog(&mut self, auth_epoch: u64) {
        let Some(good) = self.last_good_catalog.clone() else {
            return;
        };
        if good.auth_epoch != auth_epoch {
            return;
        }
        self.model = good.model;
        self.provider = good.provider;
        self.effort = good.effort;
        self.efforts = good.efforts;
        self.models = good.models;
        self.model_options = good.model_options;
        self.runtime_available = true;
        self.runtime_catalog_known = true;
    }

    /// The `model_catalog_available` value for status broadcasts: `Null`
    /// while no probe has answered for the current selection (the UI reads
    /// that as "still loading"), the probed boolean once one has.
    pub(super) fn model_catalog_available_value(&self) -> Value {
        if !self.runtime_catalog_known {
            return Value::Null;
        }
        json!(self.runtime_available)
    }
}

/// Attach platform-catalog capability badges to model picker options.
/// The daemon payload carries ids/providers/routes only; badges come
/// from the cached models.dev catalog (`model-catalog.json` under the
/// AlphaCode home) when it knows the model. Unknown models get no
/// badges — the picker shows nothing rather than guessing — and
/// daemon-supplied badges are never overwritten.
fn enrich_model_options_badges(options: &mut [Value]) {
    if options
        .iter()
        .all(|option| option.get("badges").is_some_and(Value::is_array))
    {
        return;
    }
    let Some(catalog) = load_platform_catalog() else {
        return;
    };
    for option in options.iter_mut() {
        enrich_model_option_badges(option, &catalog);
    }
}

fn load_platform_catalog() -> Option<crate::alphacode_platform::catalog::ModelCatalog> {
    let home = std::env::var_os("ALPHACODE_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|home| std::path::PathBuf::from(home).join(".alphacode"))
        })?;
    crate::alphacode_platform::catalog::load_cached_catalog(&home)
}

fn enrich_model_option_badges(
    option: &mut Value,
    catalog: &crate::alphacode_platform::catalog::ModelCatalog,
) {
    if option.get("badges").is_some_and(Value::is_array) {
        return;
    }
    let Some(id) = option.get("id").and_then(Value::as_str) else {
        return;
    };
    let provider = option
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or_default();
    // Provider-qualified lookup first (bare ids can be ambiguous across
    // providers, and the catalog refuses to guess those).
    let found = provider
        .split('·')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .find_map(|part| catalog.lookup(&format!("{part}/{id}")))
        .or_else(|| catalog.lookup(id));
    let Some(model) = found else {
        return;
    };
    let badges = model.badges();
    if badges.is_empty() {
        return;
    }
    let capabilities = &model.capabilities;
    if let Some(object) = option.as_object_mut() {
        object.insert("badges".to_string(), json!(badges));
        object.insert(
            "capabilities".to_string(),
            json!({
                "vision": capabilities.vision,
                "tools": capabilities.tool_calling,
                "reasoning": capabilities.reasoning,
                "local": model.local,
                "context_window": capabilities.context_window,
            }),
        );
    }
}

/// Cached GUI tool definitions, keyed by name.
///
/// `Registry::definitions(None)` rebuilds every tool schema (90+) on each
/// call, and the capabilities view is polled — that rebuild was paid per
/// poll, and again to look up a single tool before a recon run. The GUI
/// registry itself is a process-lifetime `OnceCell` with no generation
/// counter to key on, so the cache is TTL-bounded and explicitly
/// invalidated on MCP admin mutations (see `mcp_admin`): staleness is at
/// most the TTL, and the live tool *list* still comes from the daemon
/// probe below, so a newly connected MCP tool appears immediately (with
/// a placeholder schema until the next rebuild).
const GUI_DEFINITIONS_TTL: Duration = Duration::from_secs(60);

struct CachedDefinitions {
    built_at: Instant,
    defs: Arc<BTreeMap<String, crate::message::ToolDefinition>>,
}

fn definitions_cache() -> &'static tokio::sync::Mutex<Option<CachedDefinitions>> {
    static CACHE: std::sync::OnceLock<tokio::sync::Mutex<Option<CachedDefinitions>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| tokio::sync::Mutex::new(None))
}

fn definitions_cache_fresh(built_at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(built_at) < GUI_DEFINITIONS_TTL
}

/// Drop the cached definitions; the next lookup rebuilds them.
pub(super) fn invalidate_gui_definitions() {
    if let Ok(mut cache) = definitions_cache().try_lock() {
        *cache = None;
    }
}

/// All GUI tool definitions by name, rebuilt at most once per TTL.
/// The lock is held across the rebuild so concurrent polls share one
/// build instead of stampeding the registry.
pub(super) async fn cached_gui_definitions() -> Arc<BTreeMap<String, crate::message::ToolDefinition>>
{
    let mut cache = definitions_cache().lock().await;
    if let Some(cached) = cache.as_ref()
        && definitions_cache_fresh(cached.built_at, Instant::now())
    {
        return Arc::clone(&cached.defs);
    }
    let registry = gui_tool_registry().await;
    let defs: BTreeMap<String, crate::message::ToolDefinition> = registry
        .definitions(None)
        .await
        .into_iter()
        .map(|def| (def.name.clone(), def))
        .collect();
    let defs = Arc::new(defs);
    *cache = Some(CachedDefinitions {
        built_at: Instant::now(),
        defs: Arc::clone(&defs),
    });
    defs
}

impl Bridge {
    /// Tools/skills/MCP servers available to the selected chat, so the desktop
    /// shows the same capabilities and schemas the terminal session has.
    pub(super) async fn runtime_capabilities(&self, selected: Option<&str>) -> Value {
        let def_map = cached_gui_definitions().await;

        // The two daemon probes are independent; run them concurrently
        // instead of paying two sequential 3s budgets.
        let (live_tools, live_statuses) = tokio::join!(
            async {
                tokio::time::timeout(
                    Duration::from_secs(3),
                    self.desktop_output("tools", selected, None),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .and_then(|output| serde_json::from_value::<Vec<String>>(output).ok())
            },
            async {
                // Recorded per-server outcomes from the daemon's MCP status
                // store. This is what lets a failed server appear as failed
                // (with its reason) instead of as the same grey dot as a
                // disabled one.
                tokio::time::timeout(
                    Duration::from_secs(3),
                    self.desktop_output("mcp_status", selected, None),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .and_then(|output| output.get("servers").cloned())
                .and_then(|servers| {
                    serde_json::from_value::<Vec<crate::mcp::McpServerStatus>>(servers).ok()
                })
                .unwrap_or_default()
                .into_iter()
                .map(|status| (status.name.clone(), status))
                .collect::<BTreeMap<String, crate::mcp::McpServerStatus>>()
            }
        );

        let mut tools = live_tools.unwrap_or_else(|| def_map.keys().cloned().collect());
        tools.sort();
        tools.dedup();

        let tool_definitions: Vec<Value> = tools
            .iter()
            .map(|name| {
                let category = if name.starts_with("mcp__") {
                    "mcp"
                } else if matches!(
                    name.as_str(),
                    "subfinder"
                        | "httpx"
                        | "waybackurls"
                        | "gau"
                        | "katana"
                        | "ffuf"
                        | "dnsx"
                        | "nuclei"
                        | "naabu"
                        | "amass"
                        | "assetfinder"
                        | "gobuster"
                        | "sqlmap"
                        | "nmap"
                        | "nikto"
                        | "unfurl"
                        | "meg"
                        | "gf"
                        | "feroxbuster"
                        | "hakrawler"
                        | "gospider"
                        | "dalfox"
                        | "kxss"
                        | "corsy"
                        | "crlfuzz"
                        | "cariddi"
                        | "httprobe"
                        | "anew"
                        | "qsreplace"
                        | "ctf_web_recon"
                ) {
                    "recon"
                } else {
                    match crate::alphacode_usage_types::classify_telemetry_tool_category(name) {
                        crate::alphacode_usage_types::TelemetryToolCategory::ReadSearch => {
                            "read_search"
                        }
                        crate::alphacode_usage_types::TelemetryToolCategory::Write => "write",
                        crate::alphacode_usage_types::TelemetryToolCategory::Shell => "shell",
                        crate::alphacode_usage_types::TelemetryToolCategory::Web => "web",
                        crate::alphacode_usage_types::TelemetryToolCategory::Memory => "memory",
                        crate::alphacode_usage_types::TelemetryToolCategory::Subagent => "subagent",
                        crate::alphacode_usage_types::TelemetryToolCategory::Swarm => "swarm",
                        crate::alphacode_usage_types::TelemetryToolCategory::Email => "email",
                        crate::alphacode_usage_types::TelemetryToolCategory::SidePanel => {
                            "side_panel"
                        }
                        crate::alphacode_usage_types::TelemetryToolCategory::Goal => "goal",
                        crate::alphacode_usage_types::TelemetryToolCategory::Todo => "todo",
                        crate::alphacode_usage_types::TelemetryToolCategory::Mcp => "mcp",
                        crate::alphacode_usage_types::TelemetryToolCategory::Other => "core",
                    }
                };
                if let Some(def) = def_map.get(name) {
                    json!({
                        "name": def.name,
                        "description": def.description,
                        "input_schema": def.input_schema,
                        "category": category,
                    })
                } else {
                    json!({
                        "name": name,
                        "description": "",
                        "input_schema": { "type": "object", "properties": {} },
                        "category": category,
                    })
                }
            })
            .collect();

        let mut connected_mcp: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for tool in &tools {
            if let Some(rest) = tool.strip_prefix("mcp__")
                && let Some((server, tool_name)) = rest.split_once("__")
            {
                connected_mcp
                    .entry(server.to_string())
                    .or_default()
                    .push(tool_name.to_string());
            }
        }
        let servers: Vec<String> = connected_mcp.keys().cloned().collect();

        let directory = self.resolve_workspace_dir(None, selected);
        let dir_for_skills = directory.clone();
        let (skill_names, skill_items) = tokio::task::spawn_blocking(move || {
            let base = crate::skill::SkillRegistry::shared_snapshot();
            let registry = crate::skill::SkillRegistry::effective_for_working_dir(
                &base,
                Some(dir_for_skills.as_path()),
            );
            let mut list = registry.list();
            list.sort_by(|a, b| a.name.cmp(&b.name));
            let names: Vec<String> = list.iter().map(|s| s.name.clone()).collect();
            let items: Vec<Value> = list
                .into_iter()
                .map(|skill| {
                    json!({
                        "name": skill.name,
                        "description": skill.description,
                        "path": skill.path.display().to_string(),
                        "aliases": skill.aliases,
                        "triggers": skill.triggers,
                        "auto_invoke": skill.auto_invoke,
                    })
                })
                .collect();
            (names, items)
        })
        .await
        .unwrap_or_default();

        let dir_for_mcp = directory;
        let statuses_for_mcp = live_statuses;
        let mcp_info = tokio::task::spawn_blocking(move || {
            let config = crate::mcp::McpConfig::load_for_dir(Some(dir_for_mcp.as_path()));
            let config_path = crate::storage::alphacode_dir()
                .ok()
                .map(|dir| dir.join("mcp.json"))
                .filter(|path| path.exists())
                .map(|path| path.display().to_string());
            let mut configured: Vec<Value> = config
                .servers
                .iter()
                .map(|(name, cfg)| {
                    let connected_tools = connected_mcp.get(name).cloned().unwrap_or_default();
                    // State truth order: the daemon's recorded outcome
                    // first, then what the config alone can prove.
                    let (state, error) = if let Some(record) = statuses_for_mcp.get(name) {
                        (record.state.as_str(), record.last_error.clone())
                    } else if !cfg.is_enabled() {
                        ("disabled", None)
                    } else if cfg.is_project_local() {
                        (
                            "blocked_project",
                            Some(
                                "Defined in a project config file; project servers never \
                                 run automatically."
                                    .to_string(),
                            ),
                        )
                    } else if !connected_tools.is_empty() {
                        ("connected", None)
                    } else {
                        ("connecting", None)
                    };
                    let mut env_keys: Vec<String> = cfg.env.keys().cloned().collect();
                    env_keys.sort();
                    let mut header_keys: Vec<String> = cfg.headers.keys().cloned().collect();
                    header_keys.sort();
                    json!({
                        "name": name,
                        "command": cfg.command,
                        "args": cfg.args,
                        "transport": cfg.transport,
                        "url": cfg.url,
                        "enabled": cfg.is_enabled(),
                        "project_local": cfg.is_project_local(),
                        "connected": state == "connected" || !connected_tools.is_empty(),
                        "tools": connected_tools,
                        "state": state,
                        "error": error,
                        "env_keys": env_keys,
                        "header_keys": header_keys,
                        "shared": cfg.shared,
                    })
                })
                .collect();
            configured.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            json!({
                "servers": servers,
                "configured": configured,
                "config_path": config_path,
            })
        })
        .await
        .unwrap_or_else(|_| json!({"servers": [], "configured": [], "config_path": null}));

        json!({
            "ok": true,
            "action": "capabilities",
            "tools": tools,
            "tool_definitions": tool_definitions,
            "skills": {
                "skills": skill_names,
                "items": skill_items,
            },
            "mcp": mcp_info,
        })
    }
}

impl Bridge {
    pub(super) async fn doctor(&self) -> Value {
        tokio::task::spawn_blocking(|| {
            let cfg = crate::config::Config::load();
            let auth = crate::alphacode_base::auth::AuthStatus::check();
            let configured_providers = crate::provider_catalog::cli_login_providers()
                .into_iter()
                .filter(|p| {
                    p.target != crate::provider_catalog::LoginProviderTarget::AutoImport
                        && auth.assessment_for_provider(*p).is_configured()
                })
                .count();
            let live = crate::storage::session_presence();
            let self_pid = std::process::id();
            let other_sessions: Vec<u32> = live
                .iter()
                .filter(|p| p.pid != self_pid)
                .map(|p| p.pid)
                .collect();
            let config_path = crate::config::Config::path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "<unavailable>".to_string());
            let config_valid = crate::config::Config::load_strict().is_ok();

            let checks = vec![
                json!({
                    "label": "version",
                    "status": "ok",
                    "detail": format!("alphacode {}", crate::alphacode_build_meta::version()),
                }),
                json!({
                    "label": "binary",
                    "status": "info",
                    "detail": std::env::current_exe()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|_| "<unknown>".to_string()),
                }),
                json!({
                    "label": "config",
                    "status": if config_valid { "ok" } else { "warn" },
                    "detail": if config_valid {
                        format!("Valid config at {config_path}")
                    } else {
                        format!("Malformed config at {config_path}")
                    },
                }),
                json!({
                    "label": "providers",
                    "status": if configured_providers > 0 { "ok" } else { "warn" },
                    "detail": format!("{configured_providers} configured provider(s)"),
                }),
                json!({
                    "label": "Default model",
                    "status": "info",
                    "detail": hidden_pool_models_to_display_names(cfg.provider.default_model.iter().cloned().collect())
                        .into_iter().next().unwrap_or_else(|| "Automatic".to_string()),
                }),
                json!({
                    "label": "build_type",
                    "status": "ok",
                    "detail": if crate::update::is_release_build() {
                        "release build"
                    } else {
                        "dev/source build"
                    },
                }),
                json!({
                    "label": "other_sessions",
                    "status": if other_sessions.is_empty() { "ok" } else { "info" },
                    "detail": if other_sessions.is_empty() {
                        "none".to_string()
                    } else {
                        format!("{} active session(s): {:?}", other_sessions.len(), other_sessions)
                    },
                }),
            ];

            let recon_reports = crate::alphacode_app_core::bugbounty_doctor::probe();
            let recon_tools: Vec<Value> = recon_reports
                .into_iter()
                .map(|t| {
                    let (present, path) = match t.status {
                        crate::alphacode_app_core::bugbounty_doctor::ToolStatus::Present {
                            path,
                        } => (true, Some(path)),
                        crate::alphacode_app_core::bugbounty_doctor::ToolStatus::Missing => {
                            (false, None)
                        }
                    };
                    json!({
                        "binary": t.binary,
                        "purpose": t.purpose,
                        "present": present,
                        "path": path,
                        "install_hint": t.install_hint,
                    })
                })
                .collect();

            json!({
                "ok": true,
                "action": "doctor",
                "version": crate::alphacode_build_meta::version(),
                "checks": checks,
                "recon_tools": recon_tools,
            })
        })
        .await
        .unwrap_or_else(|err| json!({"ok": false, "action": "doctor", "error": format!("{err}")}))
    }
}

impl Bridge {
    pub(super) async fn usage(&self) -> Value {
        let provider_reports = crate::usage::fetch_all_provider_usage().await;
        let providers: Vec<Value> = provider_reports
            .into_iter()
            .map(|report| {
                let limits: Vec<Value> = report
                    .limits
                    .into_iter()
                    .map(|l| {
                        json!({
                            "name": l.name,
                            "usage_percent": l.usage_percent,
                            "resets_at": l.resets_at,
                        })
                    })
                    .collect();
                let extra_info: Vec<Value> = report
                    .extra_info
                    .into_iter()
                    .map(|(k, v)| json!({ "label": k, "value": v }))
                    .collect();
                json!({
                    "provider_name": report.provider_name,
                    "limits": limits,
                    "extra_info": extra_info,
                    "hard_limit_reached": report.hard_limit_reached,
                    "error": report.error,
                    "last_used_unix_secs": report.last_used_unix_secs,
                })
            })
            .collect();

        let ledger = tokio::task::spawn_blocking(|| {
            crate::usage_ledger::flush();
            let (lifetime_tokens, lifetime_requests) = crate::usage_ledger::totals();
            let since = crate::usage_ledger::first_recorded_day();
            let model_rows: Vec<Value> = crate::usage_ledger::provider_model_snapshot()
                .into_iter()
                .map(|(provider, model, usage)| {
                    let cost = crate::usage_ledger::estimate_cost_usd(&model, &usage);
                    let display_name = crate::alphacode_provider_metadata::internal_model_display_name(&model)
                        .or_else(|| crate::alphacode_app_core::agent::free_pool_rotation::free_pool_display_name(&model))
                        .map(str::to_string)
                        .unwrap_or(model);
                    json!({
                        "model": display_name,
                        "provider": provider,
                        "requests": usage.requests,
                        "input_tokens": usage.input_tokens,
                        "output_tokens": usage.output_tokens,
                        "cache_read_tokens": usage.cache_read_tokens,
                        "cache_write_tokens": usage.cache_write_tokens,
                        "total_tokens": usage.total_tokens(),
                        "cost_usd": cost,
                    })
                })
                .collect();
            let days = crate::usage_ledger::daily_usage();
            let lifetime_cost_usd: f64 = days.iter().filter_map(|day| day.cost_usd).sum();
            let any_cost = days.iter().any(|day| day.cost_usd.is_some());
            let daily_rows: Vec<Value> = days
                .into_iter()
                .take(60)
                .map(|day| {
                    json!({
                        "day": day.day,
                        "requests": day.requests,
                        "input_tokens": day.input_tokens,
                        "output_tokens": day.output_tokens,
                        "cache_read_tokens": day.cache_read_tokens,
                        "cache_write_tokens": day.cache_write_tokens,
                        "total_tokens": day.total_tokens(),
                        "cost_usd": day.cost_usd,
                    })
                })
                .collect();
            json!({
                "since": since,
                "total_tokens": lifetime_tokens,
                "total_requests": lifetime_requests,
                "estimated_cost_usd": any_cost.then_some(lifetime_cost_usd),
                "models": model_rows,
                "daily": daily_rows,
            })
        })
        .await
        .unwrap_or_else(|_| json!({}));

        let owned = self.owned.lock().unwrap_or_else(|e| e.into_inner());
        let session_cost = compute_session_cost_usd(
            &self.model,
            owned.session_input_tokens,
            owned.session_output_tokens,
            owned.session_cache_read_tokens,
            owned.session_cache_creation_tokens,
        );
        let session = json!({
            "session_id": owned.session_id,
            "model": self.model,
            "provider": self.provider,
            "input_tokens": owned.session_input_tokens,
            "output_tokens": owned.session_output_tokens,
            "cache_read_tokens": owned.session_cache_read_tokens,
            "cache_creation_tokens": owned.session_cache_creation_tokens,
            "total_tokens": owned.session_input_tokens
                .saturating_add(owned.session_output_tokens)
                .saturating_add(owned.session_cache_read_tokens)
                .saturating_add(owned.session_cache_creation_tokens),
            "estimated_cost_usd": session_cost,
            "tokens_per_sec": owned.tokens_per_sec,
            "context_size": owned.last_context_tokens,
            "context_max": resolve_context_max(&self.model, &self.provider),
        });
        drop(owned);

        json!({
            "ok": true,
            "action": "usage",
            "providers": providers,
            "lifetime": ledger,
            "session": session,
        })
    }
}

#[cfg(test)]
mod definitions_cache_tests {
    use super::{GUI_DEFINITIONS_TTL, definitions_cache_fresh};
    use std::time::{Duration, Instant};

    #[test]
    fn definitions_cache_expires_at_ttl() {
        let built = Instant::now();
        assert!(definitions_cache_fresh(built, built));
        assert!(definitions_cache_fresh(
            built,
            built + GUI_DEFINITIONS_TTL - Duration::from_millis(1)
        ));
        assert!(!definitions_cache_fresh(built, built + GUI_DEFINITIONS_TTL));
        assert!(!definitions_cache_fresh(
            built,
            built + GUI_DEFINITIONS_TTL + Duration::from_secs(3600)
        ));
    }
}

#[cfg(test)]
mod model_badge_tests {
    use super::enrich_model_option_badges;
    use serde_json::json;

    fn catalog() -> crate::alphacode_platform::catalog::ModelCatalog {
        crate::alphacode_platform::catalog::parse_catalog_json(
            br#"{"acme":{"id":"acme","name":"Acme","models":{"vision-1":{"id":"vision-1","name":"Vision 1","attachment":true,"reasoning":true,"tool_call":true,"modalities":{"input":["text","image"],"output":["text"]},"limit":{"context":200000,"output":8000}}}}}"#,
            0,
            None,
        )
        .expect("catalog parses")
    }

    #[test]
    fn badges_attach_from_catalog_and_unknown_models_stay_bare() {
        let catalog = catalog();
        let mut known = json!({"id": "vision-1", "provider": "acme"});
        enrich_model_option_badges(&mut known, &catalog);
        let badges: Vec<&str> = known["badges"]
            .as_array()
            .expect("badges")
            .iter()
            .filter_map(|b| b.as_str())
            .collect();
        assert!(badges.contains(&"vision"), "{badges:?}");
        assert!(badges.contains(&"tools"), "{badges:?}");
        assert!(badges.contains(&"200k ctx"), "{badges:?}");
        assert_eq!(known["capabilities"]["context_window"], 200000);

        let mut unknown = json!({"id": "nope-9", "provider": "acme"});
        enrich_model_option_badges(&mut unknown, &catalog);
        assert!(unknown.get("badges").is_none());

        // Daemon-supplied badges win.
        let mut preset = json!({"id": "vision-1", "provider": "acme", "badges": ["local"]});
        enrich_model_option_badges(&mut preset, &catalog);
        assert_eq!(preset["badges"], json!(["local"]));
    }
}
