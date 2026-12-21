//! MCP connector administration for the desktop bridge: the four actions
//! behind the Settings → Connectors hub (`mcp_probe`, `mcp_save`,
//! `mcp_remove`, `mcp_set_enabled`).
//!
//! All of them delegate to `crate::mcp::admin`, the single implementation
//! of drafts, probing, and user-config mutations. This file only translates
//! bridge payloads and, after a mutation, asks the live session to pick the
//! change up through its existing reload path (best effort: the file on
//! disk is the source of truth, and new sessions always load it fresh).
use super::*;

impl Bridge {
    /// Test a draft server definition: spawn it, list its tools, kill it.
    /// Nothing is saved.
    pub(super) async fn mcp_probe(&self, request: &BridgeRequest) -> Value {
        let Some((name, draft)) = draft_from(request) else {
            return json!({"ok": false, "action": "mcp_probe", "error": "A connector name and definition are required"});
        };
        let working_dir = self.resolve_workspace_dir(None, request.session_id.as_deref());
        // `keep` env rows resolve against wherever the value currently
        // lives (user file first via the merged view); values never come
        // back over the bridge.
        let existing = crate::mcp::admin::merged_entry(&name, Some(working_dir.as_path()));
        let config = crate::mcp::admin::resolve_draft(existing.as_ref(), &draft);
        let result =
            crate::mcp::admin::probe_server(&name, &config, Some(working_dir.as_path())).await;
        json!({
            "ok": result.ok,
            "action": "mcp_probe",
            "name": name,
            "tools": result.tools,
            "error": result.error,
        })
    }

    /// Save a server into the user config (add or edit), or install a copy
    /// of a project-defined server (`copy_project: true`).
    pub(super) async fn mcp_save(&mut self, request: &BridgeRequest) -> Value {
        let Some(payload) = request.value.as_ref() else {
            return json!({"ok": false, "action": "mcp_save", "error": "A connector definition is required"});
        };
        let name = payload
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if name.is_empty() {
            return json!({"ok": false, "action": "mcp_save", "error": "Give the connector a name"});
        }
        let working_dir = self.resolve_workspace_dir(None, request.session_id.as_deref());
        let copy_project = payload
            .get("copy_project")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let saved = if copy_project {
            crate::mcp::admin::copy_project_server(&name, Some(working_dir.as_path()))
        } else {
            let Some((_, draft)) = draft_from(request) else {
                return json!({"ok": false, "action": "mcp_save", "error": "A connector definition is required"});
            };
            let existing = crate::mcp::admin::user_entry(&name);
            let config = crate::mcp::admin::resolve_draft(existing.as_ref(), &draft);
            crate::mcp::admin::upsert_server(&name, config)
        };
        match saved {
            Ok(()) => {
                let reloaded = self.reload_live_session(request).await;
                json!({"ok": true, "action": "mcp_save", "name": name, "reloaded": reloaded})
            }
            Err(error) => {
                json!({"ok": false, "action": "mcp_save", "error": format!("{error:#}")})
            }
        }
    }

    /// Remove a server from the user config.
    pub(super) async fn mcp_remove(&mut self, request: &BridgeRequest) -> Value {
        let Some(name) = name_from(request) else {
            return json!({"ok": false, "action": "mcp_remove", "error": "A connector name is required"});
        };
        match crate::mcp::admin::remove_server(&name) {
            Ok(()) => {
                let reloaded = self.reload_live_session(request).await;
                json!({"ok": true, "action": "mcp_remove", "name": name, "reloaded": reloaded})
            }
            Err(error) => {
                json!({"ok": false, "action": "mcp_remove", "error": format!("{error:#}")})
            }
        }
    }

    /// Enable or disable a server in the user config.
    pub(super) async fn mcp_set_enabled(&mut self, request: &BridgeRequest) -> Value {
        let Some(name) = name_from(request) else {
            return json!({"ok": false, "action": "mcp_set_enabled", "error": "A connector name is required"});
        };
        let enabled = request
            .value
            .as_ref()
            .and_then(|value| value.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        match crate::mcp::admin::set_server_enabled(&name, enabled) {
            Ok(()) => {
                let reloaded = self.reload_live_session(request).await;
                json!({"ok": true, "action": "mcp_set_enabled", "name": name, "enabled": enabled, "reloaded": reloaded})
            }
            Err(error) => {
                json!({"ok": false, "action": "mcp_set_enabled", "error": format!("{error:#}")})
            }
        }
    }

    /// Ask the selected live session to reload its MCP config now, through
    /// the same reload path the `mcp` tool uses. Best effort: when no live
    /// chat is reachable (or it is busy), the saved file still takes effect
    /// in every new session, and the caller reports `reloaded: false` so
    /// the UI can say exactly that.
    async fn reload_live_session(&self, request: &BridgeRequest) -> bool {
        // A connector mutation can change the tool set; drop the cached
        // GUI definitions so the next capabilities view rebuilds them.
        super::runtime_context::invalidate_gui_definitions();
        // Reloading connectors can legitimately take longer than the
        // default desktop budget; pass the caller's budget explicitly.
        self.desktop_output_within(
            "mcp_reload",
            request.session_id.as_deref(),
            None,
            Duration::from_secs(25),
        )
        .await
        .is_ok()
    }
}

/// Extract `(name, draft)` from an `mcp_probe` / `mcp_save` payload.
fn draft_from(request: &BridgeRequest) -> Option<(String, crate::mcp::admin::ServerDraft)> {
    let payload = request.value.as_ref()?;
    let name = payload.get("name")?.as_str()?.trim().to_string();
    if name.is_empty() {
        return None;
    }
    let draft = serde_json::from_value(payload.get("draft")?.clone()).ok()?;
    Some((name, draft))
}

/// Extract the target server name from a mutation payload.
fn name_from(request: &BridgeRequest) -> Option<String> {
    let name = request
        .value
        .as_ref()?
        .get("name")?
        .as_str()?
        .trim()
        .to_string();
    if name.is_empty() { None } else { Some(name) }
}
