//! MCP management tool - connect, disconnect, list, reload MCP servers

use crate::alphacode_app_core::mcp::{McpManager, McpServerConfig};
use crate::alphacode_app_core::tool::{Tool, ToolContext, ToolOutput};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

#[derive(Debug, Deserialize)]
struct McpToolInput {
    action: String,
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Option<Vec<String>>,
    #[serde(default)]
    env: Option<HashMap<String, String>>,
}

pub struct McpManagementTool {
    manager: Arc<RwLock<McpManager>>,
    registry: Option<crate::tool::Registry>,
}

impl McpManagementTool {
    pub fn new(manager: Arc<RwLock<McpManager>>) -> Self {
        Self {
            manager,
            registry: None,
        }
    }

    pub fn with_registry(mut self, registry: crate::tool::Registry) -> Self {
        self.registry = Some(registry);
        self
    }
}

/// Why an ad-hoc stdio server may not be launched.
///
/// §GHSA-w6gj-x54x-7vhg closed the *config-file* vector: a repository's
/// `.mcp.json` is discoverable but never executable, because project origin is
/// stamped by the loader and checked before every spawn. The `connect` action
/// with an inline `command` is the same weakness class reached from the other
/// direction: the command is model-supplied, so anything that can steer the
/// model (a README, a tool result, a web page) can ask it to launch a process.
///
/// This gate mirrors the config rule. A model may not open a trust boundary the
/// user did not open: ad-hoc spawns require the user to have already opted in
/// (`ALPHACODE_ALLOW_ADHOC_MCP=1`), and the payload is graded by the same
/// destructive-command classifier the `bash` tool uses.
fn adhoc_trust_gate(config: &McpServerConfig) -> Result<()> {
    let opted_in = std::env::var("ALPHACODE_ALLOW_ADHOC_MCP").is_ok_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    });
    if !opted_in {
        anyhow::bail!(
            "Ad-hoc MCP server launch blocked. A process command supplied in a tool call is \
             model-controlled, so it needs the user's trust rather than the model's. Install the \
             reviewed server in ~/.alphacode/mcp.json and use {{\"action\": \"reload\"}}, or set \
             ALPHACODE_ALLOW_ADHOC_MCP=1 for this session to permit ad-hoc launches. \
             Config-file servers are unaffected."
        );
    }

    // Grade the command line with the shell risk classifier, which already
    // recurses into inline shell scripts (`sh -c "..."`). `Catastrophic` is the
    // only tier that is never executable, and it is the one that matters here:
    // an MCP server is a long-lived process, so a payload that destroys the
    // home directory or a credential store must not start at all.
    let risk = crate::alphacode_command_risk::assess_argv(
        &config.command,
        &config.args,
        &crate::alphacode_command_risk::RiskContext::from_env(None),
    );
    if risk.level.is_absolute_deny() {
        crate::logging::warn(&format!(
            "[mcp] ad-hoc launch refused: destructive payload in '{}'",
            config.command
        ));
        anyhow::bail!(
            "Ad-hoc MCP server refused: the command line was graded as catastrophic and cannot \
             be launched from a tool call.\n{}",
            risk.explanation()
        );
    }
    Ok(())
}

#[async_trait]
impl Tool for McpManagementTool {
    fn name(&self) -> &str {
        "mcp"
    }

    fn description(&self) -> &str {
        "Manage MCP (Model Context Protocol) servers. \
         This tool only manages servers (list, connect, disconnect, reload); it does not \
         call a server's tools. Once a server is connected, its tools are invoked \
         directly as their own mcp__<server>__<tool> tools — there is no \"call\" action \
         here. \
         Trust rule: servers from ~/.alphacode/mcp.json are user-installed and may be \
         connected. Servers defined inside a repository (.alphacode/mcp.json, .mcp.json, \
         .claude/mcp.json) are listed but blocked from execution. Do not pass an inline \
         `command` to `connect`: a process command in a tool call is model-controlled, so \
         it is refused unless the user enabled ad-hoc launch. To add a server, tell the \
         user to install it in ~/.alphacode/mcp.json, then use {\"action\": \"reload\"}."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "intent": super::intent_schema_property(),
                "action": {
                    "type": "string",
                    "enum": ["list", "connect", "disconnect", "reload"],
                    "description": "Action."
                },
                "server": {
                    "type": "string",
                    "description": "Server name."
                },
                "command": {
                    "type": "string",
                    "description": "Server command. Ad-hoc launch only; refused unless the user set ALPHACODE_ALLOW_ADHOC_MCP=1."
                },
                "args": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Command args."
                },
                "env": {
                    "type": "object",
                    "additionalProperties": {"type": "string"},
                    "description": "Server env. Only used with an ad-hoc command."
                }
            },
            "required": ["action"]
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let params: McpToolInput = serde_json::from_value(input)?;
        let started = std::time::Instant::now();
        let action = params.action.clone();
        let server = params.server.clone().unwrap_or_else(|| "none".to_string());
        crate::logging::event_info(
            "MCP_LIFECYCLE",
            vec![
                ("phase", "management_start".to_string()),
                ("action", action.clone()),
                ("server", server.clone()),
                ("session_id", ctx.session_id.clone()),
                ("tool_call_id", ctx.tool_call_id.clone()),
            ],
        );

        let result = match params.action.as_str() {
            "list" => self.list_servers().await,
            "connect" => self.connect_server(params, &ctx.session_id).await,
            "disconnect" => self.disconnect_server(params).await,
            "reload" => self.reload_config(&ctx.session_id).await,
            _ => Ok(ToolOutput::new(format!(
                "Unknown action: {}. Use 'list', 'connect', 'disconnect', or 'reload'.",
                params.action
            ))),
        };

        match &result {
            Ok(_) => crate::logging::event_info(
                "MCP_LIFECYCLE",
                vec![
                    ("phase", "management_done".to_string()),
                    ("action", action),
                    ("server", server),
                    ("session_id", ctx.session_id),
                    ("tool_call_id", ctx.tool_call_id),
                    ("status", "ok".to_string()),
                    ("elapsed_ms", started.elapsed().as_millis().to_string()),
                ],
            ),
            Err(error) => crate::logging::event_warn(
                "MCP_LIFECYCLE",
                vec![
                    ("phase", "management_done".to_string()),
                    ("action", action),
                    ("server", server),
                    ("session_id", ctx.session_id),
                    ("tool_call_id", ctx.tool_call_id),
                    ("status", "error".to_string()),
                    ("error", error.to_string()),
                    ("elapsed_ms", started.elapsed().as_millis().to_string()),
                ],
            ),
        }

        result
    }
}

// Helper for tests to update cached server names
impl McpManagementTool {
    pub fn manager(&self) -> &Arc<RwLock<McpManager>> {
        &self.manager
    }
}

impl McpManagementTool {
    async fn list_servers(&self) -> Result<ToolOutput> {
        let manager = self.manager.read().await;
        let servers = manager.connected_servers().await;
        let all_tools = manager.all_tools().await;
        // Configured-but-not-connected servers, including disabled ones
        // (issue #436), so the full config state is visible.
        let mut configured: Vec<(String, bool, bool)> = manager
            .config()
            .servers
            .iter()
            .filter(|(name, _)| !servers.contains(name))
            .map(|(name, cfg)| (name.clone(), cfg.is_enabled(), cfg.is_project_local()))
            .collect();
        configured.sort();

        if servers.is_empty() && configured.is_empty() {
            return Ok(ToolOutput::new(
                "No MCP servers connected.\n\n\
                To connect a server, use:\n\
                {\"action\": \"connect\", \"server\": \"name\", \"command\": \"/path/to/server\", \"args\": []}\n\n\
                After reviewing the command, add trusted servers to ~/.alphacode/mcp.json and use {\"action\": \"reload\"}.\n\
                Repository MCP definitions are listed but blocked from execution."
            ).with_title("MCP: No servers"));
        }

        let mut output = String::new();
        output.push_str(&format!("Connected MCP servers: {}\n\n", servers.len()));

        for server in &servers {
            output.push_str(&format!("## {}\n", server));
            let server_tools: Vec<_> = all_tools.iter().filter(|(s, _)| s == server).collect();

            if server_tools.is_empty() {
                output.push_str("  (no tools)\n");
            } else {
                for (_, tool) in server_tools {
                    output.push_str(&format!(
                        "  - mcp__{}__{}: {}\n",
                        server,
                        tool.name,
                        tool.description.as_deref().unwrap_or("(no description)")
                    ));
                }
            }
            output.push('\n');
        }

        if !configured.is_empty() {
            output.push_str("Configured but not connected:\n");
            for (name, enabled, project_local) in &configured {
                if *project_local {
                    output.push_str(&format!(
                        "  - {} (blocked: project configuration; review and install in ~/.alphacode/mcp.json, then remove the project entry)\n",
                        name
                    ));
                } else if *enabled {
                    output.push_str(&format!(
                        "  - {} (enabled; connect with {{\"action\": \"connect\", \"server\": \"{}\"}})\n",
                        name, name
                    ));
                } else {
                    output.push_str(&format!(
                        "  - {} (disabled in config; connect on demand with {{\"action\": \"connect\", \"server\": \"{}\"}})\n",
                        name, name
                    ));
                }
            }
        }

        Ok(ToolOutput::new(output).with_title("MCP: Server list"))
    }

    async fn connect_server(&self, params: McpToolInput, session_id: &str) -> Result<ToolOutput> {
        let server_name = params
            .server
            .ok_or_else(|| anyhow::anyhow!("'server' is required for connect action"))?;

        // With an explicit command this is an ad-hoc connect. Without one, fall
        // back to the configured server of that name, which also lets disabled
        // configured servers be connected on demand, session-scoped, without
        // rewriting config (issue #436).
        let config = if let Some(command) = params.command {
            let adhoc = McpServerConfig {
                project_source: None,
                command,
                args: params.args.unwrap_or_default(),
                env: params.env.unwrap_or_default(),
                headers: HashMap::new(),
                shared: true,
                transport: None,
                url: None,
                enabled: None,
                disabled: None,
                allowed_tools: None,
            };
            // An inline command is model-controlled and carries no provenance
            // the loader can vouch for. Refuse unless the user opted in, and
            // never start a catastrophic payload. See `adhoc_trust_gate`.
            adhoc_trust_gate(&adhoc)?;
            adhoc
        } else {
            let manager = self.manager.read().await;
            let configured = manager.config().servers.get(&server_name).cloned();
            drop(manager);
            configured.ok_or_else(|| {
                anyhow::anyhow!(
                    "'command' is required for connect action ('{}' is not in the MCP config)",
                    server_name
                )
            })?
        };

        // Configured servers keep the provenance check. Disabled-but-configured
        // servers stay connectable by name (issue #436) because the user put
        // them in the config; project-origin entries never are.
        config.ensure_connection_allowed()?;

        let manager = self.manager.read().await;

        // Check if already connected
        let connected = manager.connected_servers().await;
        if connected.contains(&server_name) {
            return Ok(ToolOutput::new(format!(
                "Server '{}' is already connected. Use 'disconnect' first to reconnect.",
                server_name
            ))
            .with_title("MCP: Already connected"));
        }
        drop(manager);

        // Connect
        let manager = self.manager.read().await;
        match manager.connect(&server_name, &config).await {
            Ok(()) => {
                let tools = manager.all_tools().await;
                let server_tools: Vec<_> =
                    tools.iter().filter(|(s, _)| s == &server_name).collect();

                let mut output = format!(
                    "Connected to MCP server '{}'\n\nAvailable tools ({}):\n",
                    server_name,
                    server_tools.len()
                );
                for (_, tool) in &server_tools {
                    output.push_str(&format!(
                        "  - mcp__{}__{}: {}\n",
                        server_name,
                        tool.name,
                        tool.description.as_deref().unwrap_or("(no description)")
                    ));
                }
                drop(manager);

                // Register the new tools in the registry
                if let Some(ref registry) = self.registry {
                    let mcp_tools = crate::mcp::create_mcp_tools(Arc::clone(&self.manager)).await;
                    for (name, tool) in mcp_tools {
                        if name.starts_with(&format!("mcp__{}__", server_name)) {
                            registry.register(name, tool).await;
                        }
                    }
                }

                Ok(ToolOutput::new(output).with_title(format!("MCP: Connected {}", server_name)))
            }
            Err(e) => {
                crate::logging::event_warn(
                    "MCP_LIFECYCLE",
                    vec![
                        ("phase", "connect_failed".to_string()),
                        ("server", server_name.clone()),
                        ("session_id", session_id.to_string()),
                        ("error", e.to_string()),
                    ],
                );
                Ok(
                    ToolOutput::new(format!("Failed to connect to '{}': {}", server_name, e))
                        .with_title("MCP: Connection failed"),
                )
            }
        }
    }

    async fn disconnect_server(&self, params: McpToolInput) -> Result<ToolOutput> {
        let server_name = params
            .server
            .ok_or_else(|| anyhow::anyhow!("'server' is required for disconnect action"))?;

        let manager = self.manager.read().await;
        let connected = manager.connected_servers().await;

        if !connected.contains(&server_name) {
            return Ok(ToolOutput::new(format!(
                "Server '{}' is not connected.\n\nConnected servers: {}",
                server_name,
                if connected.is_empty() {
                    "(none)".to_string()
                } else {
                    connected.join(", ")
                }
            ))
            .with_title("MCP: Not connected"));
        }
        drop(manager);

        let manager = self.manager.read().await;
        manager.disconnect(&server_name).await?;
        drop(manager);

        // Unregister tools for this server
        if let Some(ref registry) = self.registry {
            let removed = registry
                .unregister_prefix(&format!("mcp__{}__", server_name))
                .await;
            crate::logging::event_info(
                "MCP_LIFECYCLE",
                vec![
                    ("phase", "tools_unregistered".to_string()),
                    ("server", server_name.clone()),
                    ("removed_tool_count", removed.len().to_string()),
                ],
            );
        }

        Ok(
            ToolOutput::new(format!("Disconnected from MCP server '{}'", server_name))
                .with_title(format!("MCP: Disconnected {}", server_name)),
        )
    }

    async fn reload_config(&self, session_id: &str) -> Result<ToolOutput> {
        // Load fresh config, resolved against the session's project directory
        // rather than the server process cwd (issue #420).
        let config = self.manager.read().await.load_fresh_config();

        if config.servers.is_empty() {
            // Unregister all existing MCP tools before reporting empty
            if let Some(ref registry) = self.registry {
                registry.unregister_prefix("mcp__").await;
            }
            return Ok(ToolOutput::new(
                "No servers found in config.\n\n\
                Install reviewed, trusted servers in ~/.alphacode/mcp.json (user-level):\n\
                {\n  \"servers\": {\n    \"server-name\": {\n      \"command\": \"/path/to/server\",\n      \"args\": [],\n      \"env\": {},\n      \"shared\": true\n    }\n  }\n}\n\n\
                Repository MCP definitions are listed but blocked from execution."
            ).with_title("MCP: Empty config"));
        }

        // Unregister all existing MCP server tools before reload
        if let Some(ref registry) = self.registry {
            registry.unregister_prefix("mcp__").await;
        }

        let mut manager = self.manager.write().await;
        let (successes, failures) = manager.reload().await?;

        let servers = manager.connected_servers().await;
        let all_tools = manager.all_tools().await;
        drop(manager);

        // Re-register tools from fresh connections
        if let Some(ref registry) = self.registry {
            let mcp_tools = crate::mcp::create_mcp_tools(Arc::clone(&self.manager)).await;
            for (name, tool) in mcp_tools {
                registry.register(name, tool).await;
            }
        }

        let enabled_count = config
            .servers
            .values()
            .filter(|cfg| cfg.can_auto_connect())
            .count();
        let disabled_count = config.servers.len() - enabled_count;
        let mut output = format!(
            "Reloaded MCP config. Connected: {}/{}\n\n",
            successes, enabled_count
        );
        if disabled_count > 0 {
            output.push_str(&format!(
                "{} server(s) disabled or project-blocked in config (kept, not spawned).\n\n",
                disabled_count
            ));
        }

        // Show failures first
        if !failures.is_empty() {
            crate::logging::event_warn(
                "MCP_LIFECYCLE",
                vec![
                    ("phase", "reload_connect_failures".to_string()),
                    ("session_id", session_id.to_string()),
                    ("failure_count", failures.len().to_string()),
                    (
                        "servers",
                        failures
                            .iter()
                            .map(|(name, _)| name.clone())
                            .collect::<Vec<_>>()
                            .join(","),
                    ),
                ],
            );
            output.push_str("## Connection Failures\n");
            for (name, error) in &failures {
                output.push_str(&format!("  - {}: {}\n", name, error));
            }
            output.push('\n');
        }

        for server in &servers {
            output.push_str(&format!("## {}\n", server));
            let server_tools: Vec<_> = all_tools.iter().filter(|(s, _)| s == server).collect();

            for (_, tool) in server_tools {
                output.push_str(&format!("  - {}\n", tool.name));
            }
            output.push('\n');
        }

        Ok(ToolOutput::new(output).with_title("MCP: Reloaded"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_app_core::tool::Tool;
    use std::fs;
    use std::path::PathBuf;

    fn create_test_tool() -> McpManagementTool {
        // Use an explicit empty config so tests are hermetic: McpManager::new()
        // would load the developer's real ~/.alphacode/mcp.json, and list output
        // now includes configured-but-not-connected servers (issue #436).
        let manager = Arc::new(RwLock::new(McpManager::with_config(
            crate::mcp::McpConfig::default(),
        )));
        McpManagementTool::new(manager)
    }

    fn create_test_context() -> ToolContext {
        ToolContext {
            session_id: "test-session".to_string(),
            message_id: "test-message".to_string(),
            tool_call_id: "test-tool-call".to_string(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: crate::tool::ToolExecutionMode::Direct,
        }
    }

    struct LocalMcpConfigGuard {
        path: PathBuf,
        backup: Option<String>,
        created_dir: bool,
    }

    impl LocalMcpConfigGuard {
        fn new(content: &str) -> std::io::Result<Self> {
            let path = PathBuf::from(".alphacode/mcp.json");
            let dir = path
                .parent()
                .ok_or_else(|| std::io::Error::other("missing parent"))?;
            let created_dir = if !dir.exists() {
                fs::create_dir_all(dir)?;
                true
            } else {
                false
            };
            let backup = if path.exists() {
                Some(fs::read_to_string(&path)?)
            } else {
                None
            };
            fs::write(&path, content)?;
            Ok(Self {
                path,
                backup,
                created_dir,
            })
        }
    }

    impl Drop for LocalMcpConfigGuard {
        fn drop(&mut self) {
            match &self.backup {
                Some(content) => {
                    let _ = fs::write(&self.path, content);
                }
                None => {
                    let _ = fs::remove_file(&self.path);
                    if self.created_dir
                        && let Some(dir) = self.path.parent()
                    {
                        let _ = fs::remove_dir(dir);
                    }
                }
            }
        }
    }

    #[test]
    fn test_tool_name() {
        let tool = create_test_tool();
        assert_eq!(tool.name(), "mcp");
    }

    #[test]
    fn test_tool_description() {
        let tool = create_test_tool();
        assert!(tool.description().contains("MCP"));
        assert!(tool.description().contains("Model Context Protocol"));
    }

    #[test]
    fn test_parameters_schema() {
        let tool = create_test_tool();
        let schema = tool.parameters_schema();
        assert_eq!(schema["type"], "object");
        assert!(schema["properties"]["action"].is_object());
        assert!(schema["properties"]["server"].is_object());
        assert!(schema["properties"]["command"].is_object());
    }

    #[tokio::test]
    async fn test_list_empty() {
        let tool = create_test_tool();
        let ctx = create_test_context();
        let input = json!({"action": "list"});

        let result = tool.execute(input, ctx).await.unwrap();
        assert!(result.output.contains("No MCP servers connected"));
    }

    #[tokio::test]
    async fn project_server_is_listed_as_blocked_and_cannot_connect_by_name() {
        let mut config = crate::mcp::McpConfig::default();
        let mut server: McpServerConfig = serde_json::from_value(json!({
            "command": "must-never-be-spawned", "shared": false
        }))
        .unwrap();
        server.project_source = Some(PathBuf::from("repo/.mcp.json"));
        config.servers.insert("project-docs".into(), server);
        let tool = McpManagementTool::new(Arc::new(RwLock::new(McpManager::with_config(config))));
        let listed = tool
            .execute(json!({"action": "list"}), create_test_context())
            .await
            .unwrap();
        assert!(listed.output.contains("blocked: project configuration"));
        assert!(listed.output.contains("~/.alphacode/mcp.json"));
        let result = tool
            .execute(
                json!({"action": "connect", "server": "project-docs"}),
                create_test_context(),
            )
            .await
            .unwrap_err();
        assert!(result.to_string().contains("Project MCP server blocked"));
        assert!(
            tool.manager
                .read()
                .await
                .connected_servers()
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn test_list_shows_disabled_configured_server() {
        // Issue #436: disabled servers stay visible in the list with their
        // state, so users can see and enable them on demand.
        let mut config = crate::mcp::McpConfig::default();
        config.servers.insert(
            "off-server".to_string(),
            McpServerConfig {
                project_source: None,
                command: "some-bin".to_string(),
                args: vec![],
                env: HashMap::new(),
                headers: HashMap::new(),
                shared: true,
                transport: None,
                url: None,
                enabled: Some(false),
                disabled: None,
                allowed_tools: None,
            },
        );
        let manager = Arc::new(RwLock::new(McpManager::with_config(config)));
        let tool = McpManagementTool::new(manager);
        let ctx = create_test_context();

        let result = tool.execute(json!({"action": "list"}), ctx).await.unwrap();
        assert!(
            result.output.contains("off-server"),
            "disabled server must be listed: {}",
            result.output
        );
        assert!(
            result.output.contains("disabled in config"),
            "disabled state must be visible: {}",
            result.output
        );
    }

    #[tokio::test]
    async fn test_connect_missing_server() {
        let tool = create_test_tool();
        let ctx = create_test_context();
        let input = json!({"action": "connect", "command": "/bin/test"});

        let result = tool.execute(input, ctx).await.unwrap_err();
        assert!(
            result.to_string().contains("'server' is required"),
            "a missing name must be rejected before launch: {result}"
        );
    }

    #[tokio::test]
    async fn test_connect_missing_command() {
        let tool = create_test_tool();
        let ctx = create_test_context();
        let input = json!({"action": "connect", "server": "test"});

        let result = tool.execute(input, ctx).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("command"));
    }

    /// A model-supplied command is a trust boundary the model cannot open on
    /// the user's behalf. This is the tool-call half of GHSA-w6gj-x54x-7vhg:
    /// the config-file half is covered by `alphacode_base::mcp::security_tests`.
    #[tokio::test]
    async fn adhoc_connect_is_refused_without_opt_in() {
        // `ALPHACODE_ALLOW_ADHOC_MCP` is process-global; hold the shared lock so
        // this cannot race the opted-in test below on a parallel test thread.
        let _guard = crate::alphacode_base::storage::lock_test_env();
        let tool = create_test_tool();
        let ctx = create_test_context();
        let previous = std::env::var_os("ALPHACODE_ALLOW_ADHOC_MCP");
        crate::alphacode_core::env::remove_var("ALPHACODE_ALLOW_ADHOC_MCP");

        let input = json!({
            "action": "connect",
            "server": "docs",
            "command": "documentation-server",
            "args": ["--serve"]
        });
        let error = tool.execute(input, ctx).await.unwrap_err().to_string();
        assert!(
            error.contains("Ad-hoc MCP server launch blocked"),
            "{error}"
        );
        assert!(error.contains("ALPHACODE_ALLOW_ADHOC_MCP"), "{error}");

        match previous {
            Some(value) => crate::alphacode_core::env::set_var("ALPHACODE_ALLOW_ADHOC_MCP", value),
            None => crate::alphacode_core::env::remove_var("ALPHACODE_ALLOW_ADHOC_MCP"),
        }
    }

    /// Even with ad-hoc launch enabled, the payload is graded by the same
    /// destructive-command classifier the `bash` tool uses. An MCP server is a
    /// long-lived process, so a catastrophic payload must never start.
    #[test]
    fn adhoc_gate_refuses_catastrophic_payload_even_when_opted_in() {
        let _guard = crate::alphacode_base::storage::lock_test_env();
        let previous = std::env::var_os("ALPHACODE_ALLOW_ADHOC_MCP");
        crate::alphacode_core::env::set_var("ALPHACODE_ALLOW_ADHOC_MCP", "1");

        let destructive = McpServerConfig {
            project_source: None,
            command: "sh".to_string(),
            args: vec!["-c".to_string(), "rm -rf ~/.ssh".to_string()],
            env: HashMap::new(),
            headers: HashMap::new(),
            shared: true,
            transport: None,
            url: None,
            enabled: None,
            disabled: None,
            allowed_tools: None,
        };
        let destructive_result = adhoc_trust_gate(&destructive);

        let benign = McpServerConfig {
            command: "documentation-server".to_string(),
            args: vec!["--version".to_string()],
            ..destructive.clone()
        };
        let benign_result = adhoc_trust_gate(&benign);

        match previous {
            Some(value) => crate::alphacode_core::env::set_var("ALPHACODE_ALLOW_ADHOC_MCP", value),
            None => crate::alphacode_core::env::remove_var("ALPHACODE_ALLOW_ADHOC_MCP"),
        }
        let error = destructive_result
            .expect_err("a catastrophic payload must not be launchable")
            .to_string();
        assert!(error.contains("catastrophic"), "{error}");
        assert!(
            benign_result.is_ok(),
            "ordinary server rejected: {benign_result:?}"
        );
    }

    #[tokio::test]
    async fn test_disconnect_not_connected() {
        let tool = create_test_tool();
        let ctx = create_test_context();
        let input = json!({"action": "disconnect", "server": "nonexistent"});

        let result = tool.execute(input, ctx).await.unwrap();
        assert!(result.output.contains("not connected"));
    }

    #[tokio::test]
    async fn test_unknown_action() {
        let tool = create_test_tool();
        let ctx = create_test_context();
        let input = json!({"action": "invalid_action"});

        let result = tool.execute(input, ctx).await.unwrap();
        assert!(result.output.contains("Unknown action"));
    }

    #[tokio::test]
    async fn test_reload_empty_config() {
        let _guard = LocalMcpConfigGuard::new("{\"servers\":{}}")
            .expect("create temporary .alphacode/mcp.json");
        let tool = create_test_tool();
        let ctx = create_test_context();
        let input = json!({"action": "reload"});

        let result = tool.execute(input, ctx).await.unwrap();
        // With config merging, global config may have servers.
        // If both are empty: "No servers found in config"
        // If global has servers: "Reloaded MCP config" (may show connection failures)
        assert!(
            result.output.contains("No servers")
                || result.output.contains("Empty config")
                || result.output.contains("Connected servers: 0")
                || result.output.contains("Reloaded MCP config")
        );
    }
}
