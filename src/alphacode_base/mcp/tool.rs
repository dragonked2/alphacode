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
        tool_def: McpToolDef,
        manager: Arc<RwLock<McpManager>>,
    ) -> Self {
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

/// Create tools from an MCP manager
pub async fn create_mcp_tools(manager: Arc<RwLock<McpManager>>) -> Vec<(String, Arc<dyn Tool>)> {
    let mgr = manager.read().await;
    let all_tools = mgr.all_tools().await;
    drop(mgr);

    let mut tools = Vec::new();
    for (server_name, tool_def) in all_tools {
        let prefixed_name = format!("mcp__{}__{}", server_name, tool_def.name);
        let mcp_tool = McpTool::new(server_name, tool_def, Arc::clone(&manager));
        tools.push((prefixed_name, Arc::new(mcp_tool) as Arc<dyn Tool>));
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
    tool_defs
        .iter()
        .map(|tool_def| {
            let prefixed_name = format!("mcp__{}__{}", server_name, tool_def.name);
            let mcp_tool = McpTool::new(
                server_name.to_string(),
                tool_def.clone(),
                Arc::clone(&manager),
            );
            (prefixed_name, Arc::new(mcp_tool) as Arc<dyn Tool>)
        })
        .collect()
}
