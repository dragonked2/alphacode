//! Desktop operations over the regular local transport. They do not attach a
//! second terminal client or alter the terminal composer's unsent draft.

use super::{ClientConnectionInfo, SessionAgents, SessionInterruptQueues, SwarmEvent, SwarmMember};
use crate::alphacode_agent_runtime::{InterruptSignal, SoftInterruptSource};
use crate::alphacode_app_core::agent::free_pool_rotation::free_pool_display_name;
use crate::alphacode_provider_metadata::internal_model_display_name;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, atomic::AtomicU64};
use tokio::sync::{RwLock, broadcast};

/// Return raw model ids paired with their product-visible display label so
/// route/provider matching stays on the internal id while the GUI only ever
/// sees the label.
fn desktop_model_pairs(
    catalog: &crate::alphacode_provider_core::ModelCatalogSnapshot,
) -> Vec<(String, String)> {
    let allowed: HashSet<&str> = catalog
        .model_routes
        .iter()
        .filter(|route| route.available)
        .map(|route| route.model.as_str())
        .collect();
    let mut seen: HashSet<&str> = HashSet::new();
    catalog
        .available_models
        .iter()
        .filter(|model| {
            !model.trim().is_empty()
                && (catalog.model_routes.is_empty() || allowed.contains(model.as_str()))
                && seen.insert(model.as_str())
        })
        .map(|raw| {
            let label = internal_model_display_name(raw)
                .or_else(|| free_pool_display_name(raw))
                .unwrap_or(raw)
                .to_string();
            (raw.clone(), label)
        })
        .collect()
}

/// Desktop pickers offer only routes that can be used with configured auth.
/// Route-less single-provider runtimes already own their authenticated catalog.
fn desktop_model_options(
    catalog: crate::alphacode_provider_core::ModelCatalogSnapshot,
) -> Vec<String> {
    desktop_model_pairs(&catalog)
        .into_iter()
        .map(|(_, label)| label)
        .collect()
}

fn desktop_model_choices(
    catalog: &crate::alphacode_provider_core::ModelCatalogSnapshot,
) -> Vec<Value> {
    desktop_model_pairs(catalog)
        .into_iter()
        .map(|(raw, label)| {
            let providers: std::collections::BTreeSet<_> = catalog
                .model_routes
                .iter()
                .filter(|route| route.available && route.model == raw)
                .map(|route| route.provider.as_str())
                .collect();
            let provider = if providers.is_empty() {
                catalog
                    .provider_name
                    .as_deref()
                    .unwrap_or("Connected provider")
                    .to_string()
            } else {
                providers.into_iter().collect::<Vec<_>>().join(" · ")
            };
            let mut seen = HashSet::new();
            let routes: Vec<_> = catalog
                .model_routes
                .iter()
                .filter(|route| {
                    route.available
                        && route.model == raw
                        && !matches!(route.api_method.as_str(), "" | "current" | "unknown")
                        && seen.insert((route.provider.as_str(), route.api_method.as_str()))
                })
                .map(|route| json!({"provider": route.provider, "method": route.api_method}))
                .collect();
            json!({"id": label, "provider": provider, "routes": routes})
        })
        .collect()
}

fn display_model(model: &str) -> String {
    crate::alphacode_provider_metadata::internal_model_display_name(model)
        .or_else(|| {
            crate::alphacode_app_core::agent::free_pool_rotation::free_pool_display_name(model)
        })
        .unwrap_or(model)
        .to_string()
}

fn desktop_state_payload(agent: &crate::alphacode_app_core::agent::Agent) -> Value {
    let (saved, label) = agent.session_bookmark();
    let catalog = agent.model_catalog_snapshot();
    let choices = desktop_model_choices(&catalog);
    json!({
        "model": display_model(&agent.provider_model()),
        "provider": agent.provider_name(),
        "models": desktop_model_options(catalog),
        "model_options": choices,
        "effort": agent.current_reasoning_effort(),
        "efforts": agent.available_reasoning_efforts(),
        "title": agent.session_display_title(),
        "saved": saved,
        "save_label": label,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "desktop control shares existing server state"
)]
pub(super) async fn execute(
    action: &str,
    session_id: Option<&str>,
    value: Option<&str>,
    sessions: &SessionAgents,
    connections: &Arc<RwLock<HashMap<String, ClientConnectionInfo>>>,
    members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
    plans: &Arc<RwLock<HashMap<String, super::VersionedPlan>>>,
    history: &Arc<RwLock<VecDeque<SwarmEvent>>>,
    counter: &Arc<AtomicU64>,
    events: &broadcast::Sender<SwarmEvent>,
    queues: &SessionInterruptQueues,
    signals: &Arc<RwLock<HashMap<String, InterruptSignal>>>,
) -> Result<Value> {
    if action == "sessions" {
        let connected: Vec<_> = connections.read().await.values().cloned().collect();
        // Snapshot each map independently: session transitions acquire these
        // locks in other orders and must not be blocked by a desktop poll.
        let agents = sessions.read().await.clone();
        let members = members.read().await.clone();
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        for connection in connected {
            let id = connection.session_id;
            if !seen.insert(id.clone()) {
                continue;
            }
            let member = members.get(&id);
            let agent = agents.get(&id).and_then(|agent| agent.try_lock().ok());
            let (saved, save_label) = agent
                .as_ref()
                .map(|agent| agent.session_bookmark())
                .unwrap_or_default();
            let working_dir = agent
                .as_ref()
                .and_then(|agent| agent.working_dir().map(str::to_string))
                .or_else(|| {
                    member.and_then(|member| {
                        member
                            .working_dir
                            .as_ref()
                            .map(|path| path.to_string_lossy().into_owned())
                    })
                });
            rows.push(json!({
                "session_id": id,
                "friendly_name": agent.as_ref().map(|agent| agent.session_display_title()).or_else(|| member.and_then(|member| member.friendly_name.clone())),
                "is_processing": connection.is_processing || member.is_some_and(|member| member.status == "running"),
                "status": member.map(|member| member.status.clone()),
                "detail": member.and_then(|member| member.detail.clone()),
                "working_dir": working_dir,
                "saved": saved,
                "save_label": save_label,
            }));
        }
        return Ok(json!(rows));
    }

    let id = session_id
        .filter(|id| !id.is_empty())
        .context("Choose a live chat first")?;
    let connected = connections
        .read()
        .await
        .values()
        .any(|connection| connection.session_id == id);
    if !connected {
        bail!("This chat is no longer connected")
    }
    // Read-only work snapshots must remain available while the agent is busy.
    // Snapshot each map independently; never await disk I/O under a map lock.
    if action == "workflow" {
        let (swarm_id, swarm) = {
            let members = members.read().await;
            let swarm_id = members.get(id).and_then(|member| member.swarm_id.clone());
            let mut rows: Vec<_> = members
                .values()
                .filter(|member| {
                    member.session_id == id
                        || member.report_back_to_session_id.as_deref() == Some(id)
                        || swarm_id
                            .as_ref()
                            .is_some_and(|swarm| member.swarm_id.as_ref() == Some(swarm))
                })
                .map(|member| {
                    json!({
                        "session_id": member.session_id,
                        "name": member.friendly_name.as_deref().unwrap_or(&member.session_id),
                        "status": member.status,
                        "role": member.role,
                        "detail": member.detail,
                        "brief": member.task_label,
                        "task_label": member.task_label,
                        "status_age_secs": member.last_status_change.elapsed().as_secs(),
                        "todo_progress": member.todo_progress,
                        "model": display_model(member.runtime.model.as_deref().unwrap_or("unknown")),
                        "provider": member.runtime.provider,
                        "auth_method": member.runtime.auth_method,
                    })
                })
                .collect();
            rows.sort_by(|a, b| a["session_id"].as_str().cmp(&b["session_id"].as_str()));
            rows.truncate(200);
            (swarm_id, rows)
        };
        let plan = {
            let plans = plans.read().await;
            swarm_id.as_ref().and_then(|id| plans.get(id)).cloned()
        };
        let session_id = id.to_string();
        let (todos, intention) = tokio::task::spawn_blocking(move || {
            let todos = crate::todo::load_todos(&session_id)?;
            let intention = crate::todo::load_plan(&session_id)?.user_intention;
            Ok::<_, anyhow::Error>((todos, intention))
        })
        .await??;
        let todo_count = todos.len();
        let completed = todos
            .iter()
            .filter(|todo| todo.status == "completed")
            .count();
        let todos: Vec<_> = todos
            .into_iter()
            .take(300)
            .map(|todo| {
                json!({
                    "id": todo.id, "content": crate::util::truncate_str(&todo.content, 2000),
                    "status": todo.status, "group": todo.group, "blocked_by": todo.blocked_by,
                    "assigned_to": todo.assigned_to, "confidence": todo.confidence,
                })
            })
            .collect();
        let swarm_plan = plan.map(|plan| {
            let graph = crate::plan::summarize_plan_graph(&plan.items);
            let now_ms = crate::server::swarm::now_unix_ms();
            let items: Vec<_> = plan.items.iter().take(300).map(|item| {
                let progress = plan.task_progress.get(&item.id);
                json!({"id": item.id, "content": crate::util::truncate_str(&item.content, 2000), "status": item.status,
                    "assigned_to": progress.and_then(|progress| progress.assigned_session_id.as_deref()).or(item.assigned_to.as_deref()),
                    "heartbeat_age_secs": progress.and_then(|progress| progress.last_heartbeat_unix_ms.or(progress.started_at_unix_ms).or(progress.assigned_at_unix_ms)).map(|heartbeat| now_ms.saturating_sub(heartbeat) / 1000),
                    "last_detail": progress.and_then(|progress| progress.last_detail.as_deref())})
            }).collect();
            let stale_workers: Vec<_> = plan.items.iter()
                .filter(|item| item.status == "running_stale")
                .filter_map(|item| {
                    let progress = plan.task_progress.get(&item.id);
                    let session_id = progress.and_then(|progress| progress.assigned_session_id.as_deref()).or(item.assigned_to.as_deref())?;
                    let heartbeat = progress.and_then(|progress| progress.last_heartbeat_unix_ms.or(progress.started_at_unix_ms).or(progress.assigned_at_unix_ms));
                    Some(json!({"session_id": session_id, "heartbeat_age_secs": heartbeat.map(|heartbeat| now_ms.saturating_sub(heartbeat) / 1000)}))
                })
                .collect();
            json!({"version": plan.version, "item_count": plan.items.len(),
                "items": items, "stale_workers": stale_workers,
                "ready": graph.ready_ids.len(), "active": graph.active_ids.len(), "completed": graph.completed_ids.len(),
                "failed": graph.failed_ids.len(), "blocked": graph.blocked_ids.len(), "cycles": graph.cycle_ids.len(),
            })
        });
        return Ok(
            json!({"available": true, "session_id": id, "todos": todos, "todo_count": todo_count,
            "completed": completed, "intention": intention, "swarm": swarm, "swarm_plan": swarm_plan}),
        );
    }
    // MCP server statuses live in the MCP layer's process-level store, not
    // in the agent, so this read stays available while the agent is busy.
    if action == "mcp_status" {
        let servers = crate::mcp::server_statuses();
        return Ok(json!({ "servers": servers }));
    }
    let agent = sessions
        .read()
        .await
        .get(id)
        .cloned()
        .context("This chat is no longer available")?;
    match action {
        "prompt" => {
            let prompt = value.unwrap_or("");
            if prompt.trim().is_empty() || prompt.len() > 64 * 1024 {
                bail!("Enter a prompt of up to 65,536 bytes")
            }
            let swarm = super::live_turn::LiveTurnSwarmContext::new(
                members, swarms, history, counter, events,
            );
            if let Some(agent) = super::live_turn::idle_live_agent(id, sessions, members).await {
                super::fanout_session_event(
                    members,
                    id,
                    crate::protocol::ServerEvent::ExternalUserPrompt {
                        session_id: id.to_string(),
                        content: prompt.to_string(),
                    },
                )
                .await;
                super::live_turn::spawn_tracked_live_turn(
                    id,
                    agent,
                    prompt.to_string(),
                    None,
                    Some(super::truncate_detail(prompt, 120)),
                    swarm,
                );
                return Ok(json!({"sent": true, "queued": false}));
            }
            if super::queue_soft_interrupt_for_session(
                id,
                prompt.to_string(),
                false,
                SoftInterruptSource::User,
                queues,
                sessions,
            )
            .await
            {
                return Ok(json!({"sent": true, "queued": true}));
            }
            bail!("Could not deliver the prompt to this chat")
        }
        "cancel" => {
            let signal = signals
                .read()
                .await
                .get(id)
                .cloned()
                .context("This chat cannot be cancelled")?;
            signal.fire();
            for active in crate::turn_cancel_registry::active_turn_signals(id) {
                if !active.same_instance(&signal) {
                    active.fire();
                }
            }
            Ok(json!({"cancelled": true}))
        }
        "history" | "state" | "model_state" | "input_capabilities" | "refresh_auth" | "model"
        | "model_route" | "effort" | "rename" | "save" | "unsave" | "tools" | "mcp_reload" => {
            let mut agent = agent
                .try_lock()
                .map_err(|_| anyhow::anyhow!("Chat is working; try again when it is ready"))?;
            match action {
                "history" => {
                    let messages = agent.get_history();
                    let count = messages.len();
                    let recent: Vec<_> = messages
                        .into_iter()
                        .skip(count.saturating_sub(40))
                        .map(|mut message| {
                            message.content =
                                crate::util::truncate_str(&message.content, 4_000).to_string();
                            if let Some(tools) = &mut message.tool_calls {
                                tools.truncate(6);
                            }
                            message.tool_data = None;
                            message
                        })
                        .collect();
                    Ok(json!({"message_count": count, "messages": recent}))
                }
                "state" => Ok(desktop_state_payload(&agent)),
                // Readiness must not depend on catalog discovery or route enumeration.
                "model_state" => Ok(json!({
                    "model": display_model(&agent.provider_model()),
                    "provider": agent.provider_name(),
                    "effort": agent.current_reasoning_effort(),
                    "efforts": agent.available_reasoning_efforts(),
                    "supports_image_input": agent.provider_supports_image_input(),
                })),
                "input_capabilities" => Ok(json!({
                    "model": display_model(&agent.provider_model()),
                    "supports_image_input": agent.provider_supports_image_input(),
                })),
                "refresh_auth" => {
                    agent.refresh_provider_auth();
                    Ok(desktop_state_payload(&agent))
                }
                "tools" => Ok(json!(agent.tool_names().await)),
                "model" => {
                    let model = value
                        .filter(|value| !value.trim().is_empty() && value.len() <= 256)
                        .context("Choose a model")?;
                    agent.set_model(model)?;
                    Ok(
                        json!({"model": display_model(&agent.provider_model()), "provider": agent.provider_name()}),
                    )
                }
                "model_route" => {
                    let (model, provider, method): (String, String, String) =
                        serde_json::from_str(value.context("Choose a model route")?)?;
                    let catalog = agent.model_catalog_snapshot();
                    let route = catalog
                        .model_routes
                        .iter()
                        .find(|route| {
                            route.available
                                && route.model == model
                                && route.provider == provider
                                && route.api_method == method
                        })
                        .context("This model route is no longer available")?;
                    agent.set_route_selection(
                        &crate::alphacode_provider_core::RouteSelection::from_model_route(route),
                    )?;
                    Ok(
                        json!({"model": display_model(&agent.provider_model()), "provider": agent.provider_name()}),
                    )
                }
                "effort" => {
                    let effort = value
                        .filter(|value| value.len() <= 32)
                        .context("Choose a reasoning effort")?;
                    let effort = agent.set_reasoning_effort(effort)?;
                    Ok(json!({"effort": effort}))
                }
                "rename" => {
                    let title = value.map(super::client_actions::sanitize_session_title);
                    let title = title
                        .as_deref()
                        .map(str::trim)
                        .filter(|title| !title.is_empty());
                    if title.is_some_and(|title| title.chars().count() > 120) {
                        bail!("Chat titles must be 120 characters or fewer")
                    }
                    let display_title = agent.rename_session_title(title.map(str::to_string))?;
                    crate::session_list_cache::invalidate();
                    drop(agent);
                    super::fanout_session_event(
                        members,
                        id,
                        crate::protocol::ServerEvent::SessionRenamed {
                            session_id: id.to_string(),
                            title: title.map(str::to_string),
                            display_title: display_title.clone(),
                        },
                    )
                    .await;
                    Ok(json!({"display_title": display_title}))
                }
                "save" | "unsave" => {
                    let saved = action == "save";
                    let label = value.map(str::trim).filter(|label| !label.is_empty());
                    if label.is_some_and(|label| label.chars().count() > 60) {
                        bail!("Saved-chat labels must be 60 characters or fewer")
                    }
                    agent.set_session_bookmark(saved, label.map(str::to_string))?;
                    let (_, label) = agent.session_bookmark();
                    crate::session_list_cache::invalidate();
                    drop(agent);
                    super::fanout_session_event(
                        members,
                        id,
                        crate::protocol::ServerEvent::SessionBookmark {
                            session_id: id.to_string(),
                            saved,
                            label: label.clone(),
                        },
                    )
                    .await;
                    Ok(json!({"saved": saved, "label": label}))
                }
                "mcp_reload" => {
                    // The connectors hub edits mcp.json on disk; picking the
                    // change up in this live session is exactly the existing
                    // `mcp` tool reload path, invoked through the registry.
                    let registry = agent.registry();
                    let ctx = crate::alphacode_tool_core::ToolContext {
                        session_id: id.to_string(),
                        message_id: "desktop-mcp-reload".to_string(),
                        tool_call_id: "desktop-mcp-reload".to_string(),
                        working_dir: agent.working_dir().map(std::path::PathBuf::from),
                        stdin_request_tx: None,
                        graceful_shutdown_signal: None,
                        execution_mode: crate::alphacode_tool_core::ToolExecutionMode::Direct,
                    };
                    // The reload can take seconds (it respawns servers);
                    // never hold the agent lock across it.
                    drop(agent);
                    let output = registry
                        .execute("mcp", json!({ "action": "reload" }), ctx)
                        .await?;
                    Ok(json!({ "reloaded": true, "output": output.output }))
                }
                _ => {
                    // Unreachable by construction today: the outer match
                    // only routes the actions handled above into this arm.
                    // Fail gracefully instead of panicking if a future
                    // action is added to the outer gate but not here (W-18).
                    debug_assert!(
                        false,
                        "desktop action {action} gated by the outer match has no inner handler"
                    );
                    bail!("Unknown desktop action")
                }
            }
        }
        _ => bail!("Unknown desktop action"),
    }
}

#[cfg(test)]
mod tests {
    use super::{desktop_model_choices, desktop_model_options};
    use crate::alphacode_provider_core::{ModelCatalogSnapshot, ModelRoute};

    #[test]
    fn desktop_models_require_an_available_route_without_hiding_shared_models() {
        let route = |model: &str, provider: &str, available| ModelRoute {
            model: model.into(),
            provider: provider.into(),
            api_method: if provider == "test" {
                "openai-api"
            } else {
                "openai-oauth"
            }
            .into(),
            available,
            detail: String::new(),
            cheapness: None,
        };
        let catalog = ModelCatalogSnapshot::new(
            None,
            Some("logged-out-model".into()),
            [
                "logged-out-model",
                "shared",
                "local-model",
                "shared",
                "unknown",
                "",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
            vec![
                route("logged-out-model", "test", false),
                route("shared", "unavailable", false),
                route("shared", "test", true),
                route("shared", "alternate", true),
                route("shared", "test", true),
                route("local-model", "test", true),
            ],
        );
        let choices = desktop_model_choices(&catalog);
        assert_eq!(choices.len(), 2);
        assert_eq!(choices[0]["id"], "shared");
        assert_eq!(choices[0]["provider"], "alternate · test");
        assert_eq!(
            choices[0]["routes"],
            serde_json::json!([
                {"provider": "test", "method": "openai-api"},
                {"provider": "alternate", "method": "openai-oauth"}
            ])
        );
        assert_eq!(desktop_model_options(catalog), ["shared", "local-model"]);
    }

    #[test]
    fn desktop_model_display_hides_internal_route_alias() {
        let raw = crate::alphacode_provider_metadata::route_cloak::free_route_default_model();
        let shown = super::display_model(&raw);
        assert!(
            shown != raw,
            "internal route alias must not leak into desktop payloads"
        );
        assert_eq!(shown, "AlphaCloud");
    }

    #[test]
    fn desktop_models_do_not_fall_back_to_unavailable_catalogs() {
        let catalog = ModelCatalogSnapshot::new(
            None,
            None,
            vec!["unavailable".into()],
            vec![ModelRoute {
                model: "unavailable".into(),
                provider: "signed out".into(),
                api_method: "test".into(),
                available: false,
                detail: String::new(),
                cheapness: None,
            }],
        );
        assert!(desktop_model_options(catalog).is_empty());
    }

    #[test]
    fn desktop_models_preserve_route_less_runtime_and_local_model_names() {
        let catalog = ModelCatalogSnapshot::new(
            None,
            None,
            vec![
                "lmstudio/community-model".into(),
                "lmstudio/community-model".into(),
            ],
            vec![],
        );
        assert_eq!(desktop_model_options(catalog), ["lmstudio/community-model"]);
    }
}
