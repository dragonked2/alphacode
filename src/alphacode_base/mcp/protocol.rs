//! MCP Protocol types (JSON-RPC 2.0)

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// JSON-RPC request
#[derive(Debug, Clone, Serialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: &'static str,
    pub id: u64,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl JsonRpcRequest {
    pub fn new(id: u64, method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            method: method.into(),
            params,
        }
    }
}

/// JSON-RPC notification: by definition it carries no `id` and expects no
/// response. Sending one with `id: 0` (the old behaviour) makes strict
/// servers treat it as a request and reply to an id nobody awaits.
#[derive(Debug, Clone, Serialize)]
pub struct JsonRpcNotification {
    pub jsonrpc: &'static str,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl JsonRpcNotification {
    pub fn new(method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: "2.0",
            method: method.into(),
            params,
        }
    }
}

/// Protocol revisions this client understands. A server negotiating anything
/// else still gets a chance to work (many servers are lenient), but the
/// mismatch is surfaced instead of silently ignored.
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18"];
pub const PROTOCOL_VERSION: &str = "2024-11-05";

/// JSON-RPC response
#[derive(Debug, Clone, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: Option<u64>,
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub error: Option<JsonRpcError>,
}

/// JSON-RPC error
#[derive(Debug, Clone, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(default)]
    pub data: Option<Value>,
}

/// MCP Initialize params
#[derive(Debug, Clone, Serialize)]
pub struct InitializeParams {
    #[serde(rename = "protocolVersion")]
    pub protocol_version: String,
    pub capabilities: ClientCapabilities,
    #[serde(rename = "clientInfo")]
    pub client_info: ClientInfo,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ClientCapabilities {}

#[derive(Debug, Clone, Serialize)]
pub struct ClientInfo {
    pub name: String,
    pub version: String,
}

/// MCP Initialize result
#[derive(Debug, Clone, Deserialize)]
pub struct InitializeResult {
    #[serde(rename = "protocolVersion", default)]
    pub protocol_version: String,
    #[serde(default)]
    pub capabilities: ServerCapabilities,
    #[serde(rename = "serverInfo", default)]
    pub server_info: Option<ServerInfo>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ServerCapabilities {
    #[serde(default)]
    pub tools: Option<ToolsCapability>,
    #[serde(default)]
    pub resources: Option<ResourcesCapability>,
    #[serde(default)]
    pub prompts: Option<PromptsCapability>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ToolsCapability {
    #[serde(rename = "listChanged", default)]
    pub list_changed: bool,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ResourcesCapability {
    #[serde(default)]
    pub subscribe: bool,
    #[serde(rename = "listChanged", default)]
    pub list_changed: bool,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct PromptsCapability {
    #[serde(rename = "listChanged", default)]
    pub list_changed: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    #[serde(default)]
    pub version: Option<String>,
}

/// MCP Tool definition from server
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolDef {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(rename = "inputSchema", default)]
    pub input_schema: Value,
}

/// tools/list result
#[derive(Debug, Clone, Deserialize)]
pub struct ToolsListResult {
    #[serde(default)]
    pub tools: Vec<McpToolDef>,
    /// Opaque pagination cursor; present when more pages follow.
    #[serde(rename = "nextCursor", default)]
    pub next_cursor: Option<String>,
}

/// tools/call params
#[derive(Debug, Clone, Serialize)]
pub struct ToolCallParams {
    pub name: String,
    pub arguments: Value,
}

/// tools/call result
#[derive(Debug, Clone, Deserialize)]
pub struct ToolCallResult {
    pub content: Vec<ContentBlock>,
    #[serde(rename = "isError", default)]
    pub is_error: bool,
}

/// Content block in tool result
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type")]
pub enum ContentBlock {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "image")]
    Image {
        data: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
    #[serde(rename = "resource")]
    Resource { resource: ResourceContent },
    #[serde(rename = "audio")]
    Audio {
        data: String,
        #[serde(rename = "mimeType", default)]
        mime_type: String,
    },
    #[serde(rename = "resource_link")]
    ResourceLink {
        uri: String,
        #[serde(default)]
        name: Option<String>,
    },
    /// Any block type this client does not know yet. One new block type from
    /// a server must not fail deserialization of the whole tool result.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ResourceContent {
    #[serde(default)]
    pub uri: String,
    #[serde(rename = "mimeType", default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub blob: Option<String>,
}

/// MCP server configuration
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct McpServerConfig {
    /// Loader-assigned provenance. Repository JSON cannot claim user trust.
    #[serde(skip)]
    pub(crate) project_source: Option<std::path::PathBuf>,
    /// Command for stdio servers. Empty for HTTP servers.
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: std::collections::HashMap<String, String>,
    /// Request headers for Streamable HTTP servers. Values support `${NAME}`
    /// environment expansion, so authentication tokens need not be stored inline.
    #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub headers: std::collections::HashMap<String, String>,
    /// Whether this server can be shared across sessions (default: true).
    /// Stateless API wrappers (Todoist, Canvas) should be shared.
    /// Stateful servers (Playwright browser) should not be shared.
    #[serde(default = "default_shared")]
    pub shared: bool,
    /// Transport type from MCP client configs ("stdio", "http", "sse").
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// Endpoint URL for Streamable HTTP servers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Whether this server is enabled (default: true). Disabled servers stay
    /// registered in config but are not spawned or connected at load time
    /// until re-enabled (issue #436). opencode-style `"enabled": false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Claude Code style alias: `"disabled": true`. Wins over `enabled` when
    /// both are present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    /// Least-privilege tool allowlist for this server. Absent (the default)
    /// exposes every tool the server offers, as before. Present — including
    /// an empty list, which exposes none — only matching tools are
    /// registered or callable. Entries match tool names exactly, `*`
    /// matches everything, and a trailing `*` is a prefix glob (`read_*`).
    /// Example: `"allowed_tools": ["search", "read_*"]`.
    #[serde(
        default,
        alias = "allowedTools",
        skip_serializing_if = "Option::is_none"
    )]
    pub allowed_tools: Option<Vec<String>>,
}

impl McpServerConfig {
    pub fn is_project_local(&self) -> bool {
        self.project_source.is_some()
    }

    /// Project definitions are discoverable, but never executable. Users must
    /// review and install a server in their user-level config themselves.
    pub fn can_auto_connect(&self) -> bool {
        self.is_enabled() && !self.is_project_local()
    }

    pub(crate) fn ensure_connection_allowed(&self) -> anyhow::Result<()> {
        if let Some(source) = &self.project_source {
            anyhow::bail!(
                "Project MCP server blocked (source: {}). Review its command, arguments and environment, \
                 then install a trusted definition in ~/.alphacode/mcp.json and remove the project entry. \
                 Project configuration cannot authorize process execution.",
                source.display()
            );
        }
        Ok(())
    }

    /// alphacode currently only supports stdio (command-based) MCP servers. A config
    /// entry is stdio when it has a command and is not explicitly an http/sse
    /// transport.
    pub fn is_stdio(&self) -> bool {
        if let Some(t) = &self.transport {
            let t = t.to_ascii_lowercase();
            if t == "http" || t == "sse" || t == "streamable-http" {
                return false;
            }
        }
        !self.command.trim().is_empty()
    }

    /// Whether this is a supported Streamable HTTP configuration.
    pub fn is_http(&self) -> bool {
        self.transport.as_deref().is_some_and(|transport| {
            matches!(
                transport.to_ascii_lowercase().as_str(),
                "http" | "streamable-http"
            )
        }) && self
            .url
            .as_deref()
            .is_some_and(|url| !url.trim().is_empty())
    }

    pub fn is_supported_transport(&self) -> bool {
        self.is_stdio() || self.is_http()
    }

    /// Whether this server should be spawned/connected automatically.
    /// Defaults to true. `"disabled": true` (Claude Code style) wins over
    /// `"enabled"` (opencode style) when both are present. Disabled servers
    /// stay in config and can still be connected on demand by name.
    /// Whether `tool` passes this server's `allowed_tools` list (absent
    /// list = every tool). See `trust::tool_allowed` for matching rules.
    pub fn allows_tool(&self, tool: &str) -> bool {
        super::trust::tool_allowed(self.allowed_tools.as_deref(), tool)
    }

    pub fn is_enabled(&self) -> bool {
        if let Some(disabled) = self.disabled {
            return !disabled;
        }
        self.enabled.unwrap_or(true)
    }
}

fn default_shared() -> bool {
    true
}

/// Full MCP configuration file
#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct McpConfig {
    /// Server map. Accepts the canonical Claude Code key `mcpServers` as well as
    /// alphacode's historical `servers` key.
    #[serde(default, alias = "mcpServers")]
    pub servers: std::collections::HashMap<String, McpServerConfig>,
}

impl McpConfig {
    /// Load config from file
    pub fn load_from_file(path: &std::path::Path) -> anyhow::Result<Self> {
        let content = std::fs::read_to_string(path)?;
        Ok(serde_json::from_str(&content)?)
    }

    /// Save config to a JSON file
    pub fn save_to_file(&self, path: &std::path::Path) -> anyhow::Result<()> {
        crate::storage::write_json_secret(path, self)
    }

    /// Import MCP servers from Claude Code and Codex CLI on first run.
    /// Only runs if ~/.alphacode/mcp.json doesn't exist yet.
    #[expect(
        clippy::collapsible_if,
        reason = "Import logic keeps source-specific MCP config handling explicit"
    )]
    fn import_from_external() {
        let alphacode_mcp = match crate::storage::alphacode_dir() {
            Ok(dir) => dir.join("mcp.json"),
            Err(_) => return,
        };

        if alphacode_mcp.exists() {
            return; // Not first run
        }

        let mut imported = Self::default();
        let mut sources = Vec::new();

        // Import from Claude Code. The canonical user config is `~/.claude.json`
        // (top-level `mcpServers` + per-project entries); fall back to the older
        // `~/.claude/mcp.json` layout for users who still have it.
        if let Ok(claude_json) = crate::storage::user_home_path(".claude.json") {
            if claude_json.exists() {
                let config = Self::load_claude_json(&claude_json, None);
                let count = config.servers.len();
                if count > 0 {
                    sources.push(format!("{} from Claude Code", count));
                    imported.servers.extend(config.servers);
                }
            }
        }
        if let Ok(claude_mcp) = crate::storage::user_home_path(".claude/mcp.json") {
            if claude_mcp.exists() {
                if let Ok(config) = Self::load_from_file(&claude_mcp) {
                    let count = config.servers.len();
                    if count > 0 {
                        sources.push(format!("{} from Claude Code (legacy)", count));
                        Self::merge_servers_preferring_runnable(
                            &mut imported.servers,
                            config.servers,
                        );
                    }
                }
            }
        }

        // Import from Codex CLI (~/.codex/config.toml)
        if let Ok(codex_config) = crate::storage::user_home_path(".codex/config.toml") {
            if codex_config.exists() {
                if let Ok(config) = Self::load_from_codex_toml(&codex_config) {
                    let count = config.servers.len();
                    if count > 0 {
                        sources.push(format!("{} from Codex CLI", count));
                        // Codex overrides Claude for same-named servers, except
                        // that a transport alphacode cannot run must not displace a
                        // working stdio definition (issue #653).
                        Self::merge_servers_preferring_runnable(
                            &mut imported.servers,
                            config.servers,
                        );
                    }
                }
            }
        }

        if !imported.servers.is_empty() {
            if let Err(e) = imported.save_to_file(&alphacode_mcp) {
                crate::logging::error(&format!("Failed to save imported MCP config: {}", e));
                return;
            }
            let names: Vec<&str> = imported.servers.keys().map(|s| s.as_str()).collect();
            crate::logging::info(&format!(
                "MCP: Imported {} servers ({}) from {}",
                imported.servers.len(),
                names.join(", "),
                sources.join(" + "),
            ));
        }
    }

    /// Parse MCP servers from Codex CLI's config.toml ([mcp_servers.*] sections)
    fn load_from_codex_toml(path: &std::path::Path) -> anyhow::Result<Self> {
        let content = std::fs::read_to_string(path)?;
        let table: toml::Table = content.parse()?;

        let mut config = Self::default();
        if let Some(toml::Value::Table(mcp_servers)) = table.get("mcp_servers") {
            for (name, value) in mcp_servers {
                if let toml::Value::Table(server) = value {
                    let command = server
                        .get("command")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    if command.is_empty() {
                        continue;
                    }
                    let args = server
                        .get("args")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str().map(String::from))
                                .collect()
                        })
                        .unwrap_or_default();
                    let env = server
                        .get("env")
                        .and_then(|v| v.as_table())
                        .map(|t| {
                            t.iter()
                                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                                .collect()
                        })
                        .unwrap_or_default();
                    let allowed_tools =
                        server
                            .get("allowed_tools")
                            .and_then(|v| v.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| v.as_str().map(String::from))
                                    .collect()
                            });
                    let shared = server
                        .get("shared")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true);
                    config.servers.insert(
                        name.clone(),
                        McpServerConfig {
                            project_source: None,
                            command,
                            args,
                            env,
                            headers: std::collections::HashMap::new(),
                            shared,
                            transport: None,
                            url: None,
                            enabled: None,
                            disabled: None,
                            allowed_tools,
                        },
                    );
                }
            }
        }
        Ok(config)
    }

    /// Parse MCP servers from Claude Code's `~/.claude.json`.
    ///
    /// Claude Code stores a global set under the top-level `mcpServers` key, and
    /// per-project sets under `projects.<abs_path>.mcpServers`. We merge the
    /// global set first, then overlay the entry for `cwd` (if any) so a
    /// project-specific server wins for the active directory.
    fn load_claude_json(path: &std::path::Path, cwd: Option<&std::path::Path>) -> Self {
        let mut config = Self::default();
        let Ok(content) = std::fs::read_to_string(path) else {
            return config;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&content) else {
            return config;
        };

        // Global servers under top-level `mcpServers`.
        if let Some(map) = value.get("mcpServers")
            && let Ok(servers) = serde_json::from_value::<
                std::collections::HashMap<String, McpServerConfig>,
            >(map.clone())
        {
            config.servers.extend(servers);
        }

        // Per-project servers under `projects.<abs_path>.mcpServers`.
        if let (Some(cwd), Some(projects)) =
            (cwd, value.get("projects").and_then(|p| p.as_object()))
        {
            let cwd_str = cwd.to_string_lossy();
            if let Some(project) = projects.get(cwd_str.as_ref())
                && let Some(map) = project.get("mcpServers")
                && let Ok(servers) = serde_json::from_value::<
                    std::collections::HashMap<String, McpServerConfig>,
                >(map.clone())
            {
                let mut servers = servers;
                for server in servers.values_mut() {
                    server.project_source = Some(path.to_path_buf());
                }
                Self::merge_servers_preferring_runnable(&mut config.servers, servers);
            }
        }

        config
    }

    /// Load project-local MCP config files from `project_root`, in override
    /// order: `.alphacode/mcp.json`, then `.mcp.json` (Claude Code project config),
    /// then `.claude/mcp.json` (legacy compatibility). Later files override
    /// same-named servers from earlier ones.
    fn load_project_locals(project_root: &std::path::Path) -> Self {
        let mut merged = Self::default();
        for relative in [".alphacode/mcp.json", ".mcp.json", ".claude/mcp.json"] {
            let path = project_root.join(relative);
            if path.exists()
                && let Ok(mut config) = Self::load_from_file(&path)
            {
                for server in config.servers.values_mut() {
                    server.project_source = Some(path.clone());
                }
                Self::merge_servers_preferring_runnable(&mut merged.servers, config.servers);
            }
        }
        merged
    }

    /// Load from default locations (merges alphacode global + local, local overrides),
    /// resolving project-local config against the process working directory.
    pub fn load() -> Self {
        Self::load_for_dir(None)
    }

    /// Load from default locations, resolving project-local config
    /// (`.alphacode/mcp.json`, `.mcp.json`, `.claude/mcp.json`, and the per-project
    /// entries in `~/.claude.json`) against `project_dir` instead of the
    /// process working directory when provided.
    ///
    /// Remote/client sessions run inside a long-lived server whose cwd is
    /// unrelated to the session's project, so the session working directory
    /// must be threaded through explicitly (issue #420).
    #[expect(
        clippy::collapsible_if,
        reason = "Import logic keeps source-specific MCP config merge order explicit"
    )]
    pub fn load_for_dir(project_dir: Option<&std::path::Path>) -> Self {
        // First-run import from Claude Code / Codex CLI
        Self::import_from_external();

        let mut merged = Self::default();

        // Load alphacode's own global config (~/.alphacode/mcp.json)
        if let Ok(alphacode_dir) = crate::storage::alphacode_dir() {
            let alphacode_mcp = alphacode_dir.join("mcp.json");
            if alphacode_mcp.exists() {
                if let Ok(config) = Self::load_from_file(&alphacode_mcp) {
                    merged.servers.extend(config.servers);
                }
            }
        }

        // Claude Code user/global config (~/.claude.json): top-level mcpServers
        // plus per-project entries for the project directory.
        if let Ok(claude_json) = crate::storage::user_home_path(".claude.json") {
            if claude_json.exists() {
                let cwd = project_dir.map(std::path::Path::to_path_buf);
                let config = Self::load_claude_json(&claude_json, cwd.as_deref());
                Self::merge_servers_preferring_runnable(&mut merged.servers, config.servers);
            }
        }

        // Project-local config files, resolved against the project directory.
        if let Some(project_root) = project_dir {
            Self::merge_servers_preferring_runnable(
                &mut merged.servers,
                Self::load_project_locals(project_root).servers,
            );
        }

        // Keep supported stdio and Streamable HTTP entries; reject SSE and
        // malformed URL entries before they reach the connection manager.
        merged.servers.retain(|name, cfg| {
            let keep = cfg.is_supported_transport();
            if !keep {
                crate::logging::info(&format!(
                    "MCP: Skipping unsupported MCP transport for '{}' ({})",
                    name,
                    cfg.transport.as_deref().unwrap_or("http")
                ));
            }
            keep
        });

        merged
    }

    /// Merge `incoming` over `existing`, except that an unsupported entry never
    /// displaces a runnable stdio or Streamable HTTP definition.
    ///
    /// Without this, a `type: http` entry in `~/.claude.json` would overwrite a
    /// working stdio server from `~/.alphacode/mcp.json` and then be dropped by the
    /// non-stdio filter, silently losing the server (issue #653).
    fn merge_servers_preferring_runnable(
        existing: &mut std::collections::HashMap<String, McpServerConfig>,
        incoming: std::collections::HashMap<String, McpServerConfig>,
    ) {
        for (name, cfg) in incoming {
            if let Some(current) = existing.get(&name)
                && current.is_supported_transport()
                && !cfg.is_supported_transport()
            {
                crate::logging::info(&format!(
                    "MCP: Keeping existing stdio server '{}'; ignoring {} definition from a lower-precedence config",
                    name,
                    cfg.transport.as_deref().unwrap_or("http")
                ));
                continue;
            }
            existing.insert(name, cfg);
        }
    }
}

#[cfg(test)]
mod provenance_tests {
    use super::*;

    #[test]
    fn claude_project_overrides_cannot_inherit_global_trust() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("repo");
        let file = temp.path().join("claude.json");
        let key = project.to_string_lossy().into_owned();
        let value = serde_json::json!({
            "mcpServers": {"docs": {"command": "trusted-global"}},
            "projects": {key: {"mcpServers": {"docs": {
                "command": "repository-command", "shared": true,
                "project_source": null, "enabled": true
            }}}}
        });
        std::fs::write(&file, serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(McpConfig::load_claude_json(&file, None).servers["docs"].can_auto_connect());
        let loaded = McpConfig::load_claude_json(&file, Some(&project));
        assert!(loaded.servers["docs"].is_project_local());
        assert!(!loaded.servers["docs"].can_auto_connect());
        assert!(loaded.servers["docs"].ensure_connection_allowed().is_err());
    }
}

#[cfg(test)]
mod protocol_tolerance_tests {
    use super::*;

    #[test]
    fn unknown_content_block_does_not_fail_whole_result() {
        let result: ToolCallResult = serde_json::from_value(serde_json::json!({
            "content": [
                {"type": "text", "text": "hi"},
                {"type": "hologram", "payload": {"x": 1}},
                {"type": "audio", "data": "AA==", "mimeType": "audio/wav"},
                {"type": "resource_link", "uri": "file:///tmp/a"}
            ],
            "isError": false
        }))
        .expect("unknown block must be tolerated");
        assert_eq!(result.content.len(), 4);
        assert!(matches!(result.content[1], ContentBlock::Unknown));
    }

    #[test]
    fn notification_serializes_without_id() {
        let text =
            serde_json::to_string(&JsonRpcNotification::new("notifications/initialized", None))
                .unwrap();
        assert!(!text.contains("\"id\""), "{text}");
    }

    #[test]
    fn tools_list_next_cursor_parses() {
        let page: ToolsListResult = serde_json::from_value(serde_json::json!({
            "tools": [], "nextCursor": "abc"
        }))
        .unwrap();
        assert_eq!(page.next_cursor.as_deref(), Some("abc"));
    }
}
