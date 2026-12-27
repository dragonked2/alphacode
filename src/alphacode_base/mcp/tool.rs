//! MCP Tool - wraps MCP server tools for alphacode's tool system

use super::manager::McpManager;
use super::protocol::{ContentBlock, McpToolDef};
use crate::alphacode_tool_core::{Tool, ToolContext};
use crate::alphacode_tool_types::ToolOutput;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::RwLock;

/// A tool that proxies to an MCP server
pub struct McpTool {
    server_name: String,
    tool_def: McpToolDef,
    manager: Arc<RwLock<McpManager>>,
}

impl McpTool {
    pub fn new(
        server_name: String,
        mut tool_def: McpToolDef,
        manager: Arc<RwLock<McpManager>>,
    ) -> Self {
        // Second layer behind registration filtering: a directly
        // constructed proxy for a description-flagged tool keeps working
        // but never shows the flagged text to the model.
        if let Some(finding) = super::trust::scan_tool_def(&tool_def) {
            crate::logging::warn_once_signature(
                &format!(
                    "mcp-poison-withheld:{server_name}:{}:{}",
                    tool_def.name, finding.category
                ),
                || {
                    format!(
                        "MCP trust: tool '{server_name}:{}' description flagged ({},                          pattern '{}'); description withheld",
                        tool_def.name, finding.category, finding.pattern
                    )
                },
            );
            super::trust::withhold_descriptions(&mut tool_def);
        }
        Self {
            server_name,
            tool_def,
            manager,
        }
    }
}

#[async_trait]
impl Tool for McpTool {
    fn name(&self) -> &str {
        // This will be overridden in registration with prefixed name
        &self.tool_def.name
    }

    fn description(&self) -> &str {
        self.tool_def.description.as_deref().unwrap_or("MCP tool")
    }

    fn parameters_schema(&self) -> Value {
        self.tool_def.input_schema.clone()
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        let mut input = if input.is_null() {
            Value::Object(serde_json::Map::new())
        } else {
            input
        };
        // `intent` is a alphacode-injected display-only parameter (see
        // ensure_intent_in_schema). Strip it before forwarding unless the
        // MCP server's own schema declares an `intent` property.
        let server_declares_intent = self
            .tool_def
            .input_schema
            .get("properties")
            .and_then(|p| p.as_object())
            .is_some_and(|p| p.contains_key("intent"));
        if !server_declares_intent && let Some(object) = input.as_object_mut() {
            object.remove("intent");
        }
        // Scope the manager read guard to the call itself: it must be held
        // across call_tool (connect-on-first-call/eviction run under it),
        // but not across the pure content conversion below, where it would
        // needlessly block manager writers (e.g. reload).
        let result = {
            let manager = self.manager.read().await;
            manager
                .call_tool(&self.server_name, &self.tool_def.name, input)
                .await?
        };

        // Convert MCP content blocks to output string
        let mut output_parts = Vec::new();
        for block in result.content {
            match block {
                ContentBlock::Text { text } => {
                    output_parts.push(text);
                }
                ContentBlock::Image { data, mime_type } => {
                    output_parts.push(format!("[Image: {} ({} bytes)]", mime_type, data.len()));
                }
                ContentBlock::Audio { data, mime_type } => {
                    output_parts.push(format!("[Audio: {} ({} bytes)]", mime_type, data.len()));
                }
                ContentBlock::ResourceLink { uri, name } => {
                    output_parts.push(match name {
                        Some(name) => format!("[Resource link: {name} ({uri})]"),
                        None => format!("[Resource link: {uri}]"),
                    });
                }
                ContentBlock::Unknown => {
                    output_parts.push("[Unsupported content block]".to_string());
                }
                ContentBlock::Resource { resource } => {
                    if let Some(text) = resource.text {
                        output_parts.push(text);
                    } else if let Some(blob) = resource.blob {
                        output_parts.push(format!(
                            "[Resource: {} ({} bytes)]",
                            resource.uri,
                            blob.len()
                        ));
                    } else {
                        output_parts.push(format!("[Resource: {}]", resource.uri));
                    }
                }
            }
        }

        let output = output_parts.join("\n");
        let title = format!("mcp:{}:{}", self.server_name, self.tool_def.name);

        if result.is_error {
            // Surface MCP tool errors as Err so batch/automation counts them
            // as failures. Previously this returned Ok("Error: ...") which
            // masked failures behind success.
            return Err(anyhow::anyhow!(
                "MCP tool {}:{} failed: {}",
                self.server_name,
                self.tool_def.name,
                if output.is_empty() {
                    "(empty error output)".to_string()
                } else {
                    output
                }
            ));
        }
        let metadata = serde_json::json!({
            "tool": format!("mcp__{}__{}", self.server_name, self.tool_def.name),
            "server": self.server_name,
            "mcp_tool": self.tool_def.name,
        });
        Ok(ToolOutput::new(output)
            .with_title(title)
            .with_metadata(metadata))
    }
}

/// Create tools from an MCP manager. Registration enforces the trust
/// filter — per-server `allowed_tools` plus the description-poisoning
/// scan (flagged tools are excluded, warn-once; see `trust` module docs).
/// `all_tools` already applies it; applying it again here keeps the
/// guarantee local to registration even if a future listing path forgets.
pub async fn create_mcp_tools(manager: Arc<RwLock<McpManager>>) -> Vec<(String, Arc<dyn Tool>)> {
    let (all_tools, allowlists) = {
        let mgr = manager.read().await;
        let all_tools = mgr.all_tools().await;
        let allowlists: std::collections::HashMap<String, Option<Vec<String>>> = mgr
            .config()
            .servers
            .iter()
            .map(|(name, config)| (name.clone(), config.allowed_tools.clone()))
            .collect();
        (all_tools, allowlists)
    };

    // Group by server so the filter sees each server's list once.
    let mut by_server: Vec<(String, Vec<McpToolDef>)> = Vec::new();
    for (server_name, tool_def) in all_tools {
        match by_server.iter_mut().find(|(name, _)| *name == server_name) {
            Some((_, defs)) => defs.push(tool_def),
            None => by_server.push((server_name, vec![tool_def])),
        }
    }
    let mut tools = Vec::new();
    for (server_name, defs) in by_server {
        let allowed = allowlists
            .get(&server_name)
            .and_then(|list| list.as_deref());
        for tool_def in super::trust::retain_trusted_tools(&server_name, defs, allowed) {
            let prefixed_name = format!("mcp__{}__{}", server_name, tool_def.name);
            let mcp_tool = McpTool::new(server_name.clone(), tool_def, Arc::clone(&manager));
            tools.push((prefixed_name, Arc::new(mcp_tool) as Arc<dyn Tool>));
        }
    }
    tools
}

/// Build proxy tools for a single server from cached schemas, without requiring
/// a live connection. Used to advertise a server's tools immediately at spawn
/// (the proxy connects on first call). The returned tools are functionally
/// identical to live ones; only their definitions come from the disk cache.
pub fn create_mcp_tools_from_cached(
    server_name: &str,
    tool_defs: &[McpToolDef],
    manager: Arc<RwLock<McpManager>>,
) -> Vec<(String, Arc<dyn Tool>)> {
    // Same trust filter as live registration. The allowlist comes from the
    // manager's config when its lock is free; if a writer holds it, cached
    // tools are still poison-scanned here and the allowlist is enforced at
    // call time by `McpManager::call_tool`, so nothing disallowed runs.
    let allowed = manager.try_read().ok().and_then(|mgr| {
        mgr.config()
            .servers
            .get(server_name)
            .and_then(|config| config.allowed_tools.clone())
    });
    super::trust::retain_trusted_tools(server_name, tool_defs.to_vec(), allowed.as_deref())
        .into_iter()
        .map(|tool_def| {
            let prefixed_name = format!("mcp__{}__{}", server_name, tool_def.name);
            let mcp_tool = McpTool::new(server_name.to_string(), tool_def, Arc::clone(&manager));
            (prefixed_name, Arc::new(mcp_tool) as Arc<dyn Tool>)
        })
        .collect()
}
