//! User-facing MCP server administration: the one-shot probe and the
//! mutations of the user-level config file.
//!
//! This is the single implementation behind every front door (the GUI
//! connectors hub today; anything else later calls the same functions), so
//! the hub, the file on disk, and the loader can never disagree about what
//! a draft means or what an error says.
//!
//! Invariants kept here:
//! - Mutations write only the user-level file (`~/.alphacode/mcp.json`),
//!   through the existing `McpConfig::save_to_file`. Project-local entries
//!   are never mutated; copying one into the user file is an explicit,
//!   separate operation.
//! - Env values are resolved on this side of the bridge. A draft carries
//!   env *rows*; a `keep` row copies the stored value server-side, so a
//!   secret never has to round-trip to a UI to survive an edit.

use super::client::McpClient;
use super::protocol::{McpConfig, McpServerConfig, McpToolDef};
use super::status;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long a probe waits for a server to answer before giving up.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

// ---------------------------------------------------------------------------
// Probe
// ---------------------------------------------------------------------------

/// Why a probe failed, in terms a user can act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeErrorKind {
    /// The command does not exist.
    NotFound,
    /// The command exists but is not executable.
    NotExecutable,
    /// The command ran but did not answer as an MCP server in time.
    Timeout,
    /// The server broke the MCP protocol (e.g. non-JSON on stdout).
    Protocol,
    /// The server answered with a JSON-RPC error of its own.
    ServerError,
    /// The process exited before completing the handshake.
    ExitedEarly,
    /// The definition comes from a project file; project servers never run.
    BlockedProject,
    /// The transport cannot run (for example, legacy SSE).
    UnsupportedTransport,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProbeError {
    pub kind: ProbeErrorKind,
    /// Human message, safe to show in the UI as-is.
    pub message: String,
    /// Extra raw detail (usually the server's last stderr line).
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProbeResult {
    pub ok: bool,
    pub tools: Vec<McpToolDef>,
    pub error: Option<ProbeError>,
}

impl ProbeResult {
    fn failed(error: ProbeError) -> Self {
        Self {
            ok: false,
            tools: Vec::new(),
            error: Some(error),
        }
    }
}

/// Spawn a server exactly as the client would, initialize it, list its
/// tools, and kill it — without registering anything into a live session.
/// This is what "Test" means in the hub: the user commits to something
/// they have seen work.
pub async fn probe_server(
    name: &str,
    config: &McpServerConfig,
    working_dir: Option<&Path>,
) -> ProbeResult {
    if config.is_project_local() {
        return ProbeResult::failed(ProbeError {
            kind: ProbeErrorKind::BlockedProject,
            message: "This server is defined by a project file, and project servers never run \
                      automatically. Install a copy in your own config to use it."
                .to_string(),
            detail: None,
        });
    }
    if !config.is_supported_transport() {
        return ProbeResult::failed(ProbeError {
            kind: ProbeErrorKind::UnsupportedTransport,
            message: "This MCP transport is not supported. Use stdio or Streamable HTTP; \
                      legacy SSE servers are not supported."
                .to_string(),
            detail: None,
        });
    }

    status::clear_diagnostics(name);
    let connect = McpClient::connect_in_dir_for_probe(name.to_string(), config, working_dir);
    match tokio::time::timeout(PROBE_TIMEOUT, connect).await {
        Ok(Ok(mut client)) => {
            let tools = client.tools();
            client.shutdown().await;
            ProbeResult {
                ok: true,
                tools,
                error: None,
            }
        }
        Ok(Err(error)) => ProbeResult::failed(classify_probe_error(
            &error,
            &config.command,
            &status::diagnostics_for(name),
        )),
        Err(_) => {
            let diag = status::diagnostics_for(name);
            if let Some(line) = &diag.first_non_json_line {
                return ProbeResult::failed(ProbeError {
                    kind: ProbeErrorKind::Protocol,
                    message: format!(
                        "The server printed non-MCP output on startup (often a banner or a \
                         log line). Its first output line was: {}",
                        truncate_line(line)
                    ),
                    detail: diag.last_stderr_line.clone(),
                });
            }
            ProbeResult::failed(ProbeError {
                kind: ProbeErrorKind::Timeout,
                message: format!(
                    "The command ran but didn't answer as an MCP server within {} s. Check \
                     the arguments — is this the server's stdio entry point?",
                    PROBE_TIMEOUT.as_secs()
                ),
                detail: diag.last_stderr_line.clone(),
            })
        }
    }
}

/// Translate a raw connect failure into the hub's message table. The raw
/// chain stays available in `detail` (and in the log); the message is what
/// the user reads.
pub fn classify_probe_error(
    error: &anyhow::Error,
    command: &str,
    diag: &status::McpServerDiagnostics,
) -> ProbeError {
    let detail = diag.last_stderr_line.clone();
    let chain_text = format!("{error:#}");

    // Spawn failures: the io::Error is in the chain.
    if let Some(io) = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<std::io::Error>())
    {
        match io.kind() {
            std::io::ErrorKind::NotFound => {
                return ProbeError {
                    kind: ProbeErrorKind::NotFound,
                    message: format!(
                        "Command not found: `{command}`. Install it, or use the full path \
                         to the command."
                    ),
                    detail,
                };
            }
            std::io::ErrorKind::PermissionDenied => {
                return ProbeError {
                    kind: ProbeErrorKind::NotExecutable,
                    message: "That file exists but isn't executable. Check the path or its \
                              permissions."
                        .to_string(),
                    detail,
                };
            }
            _ => {}
        }
    }

    if chain_text.contains("Project MCP server blocked") {
        return ProbeError {
            kind: ProbeErrorKind::BlockedProject,
            message: "This server is defined by a project file, and project servers never \
                      run automatically. Install a copy in your own config to use it."
                .to_string(),
            detail,
        };
    }

    if let Some(line) = &diag.first_non_json_line {
        return ProbeError {
            kind: ProbeErrorKind::Protocol,
            message: format!(
                "The server printed non-MCP output on startup (often a banner or a log \
                 line). Its first output line was: {}",
                truncate_line(line)
            ),
            detail,
        };
    }

    // A JSON-RPC error object from the server itself (the client surfaces
    // it as "MCP error <code>: <message>"). The server's own words are the
    // most useful fact, so this outranks the exit check below.
    for cause in error.chain() {
        let text = cause.to_string();
        if let Some(rest) = text.strip_prefix("MCP error ")
            && let Some((_, server_message)) = rest.split_once(": ")
        {
            return ProbeError {
                kind: ProbeErrorKind::ServerError,
                message: format!("The server returned an error: {server_message}"),
                detail,
            };
        }
    }

    if let Some(start) = chain_text.find("the server process exited (") {
        let rest = &chain_text[start + "the server process exited (".len()..];
        let status_text = rest.split(')').next().unwrap_or("unknown");
        return ProbeError {
            kind: ProbeErrorKind::ExitedEarly,
            message: format!("The server exited immediately ({status_text})."),
            detail,
        };
    }

    if chain_text.contains("timed out") {
        return ProbeError {
            kind: ProbeErrorKind::Timeout,
            message: format!(
                "The command ran but didn't answer as an MCP server within {} s. Check \
                 the arguments — is this the server's stdio entry point?",
                PROBE_TIMEOUT.as_secs()
            ),
            detail,
        };
    }

    if chain_text.contains("transport closed") {
        return ProbeError {
            kind: ProbeErrorKind::ExitedEarly,
            message: "The server closed the connection before answering as an MCP server."
                .to_string(),
            detail,
        };
    }

    ProbeError {
        kind: ProbeErrorKind::Protocol,
        message: "The server could not be started as an MCP server.".to_string(),
        detail: Some(chain_text),
    }
}

fn truncate_line(line: &str) -> String {
    const MAX: usize = 200;
    if line.chars().count() <= MAX {
        return line.to_string();
    }
    let mut out: String = line.chars().take(MAX).collect();
    out.push('…');
    out
}

// ---------------------------------------------------------------------------
// Drafts (what a front door sends when the user adds or edits a server)
// ---------------------------------------------------------------------------

/// One env row in a draft. `keep` copies the stored value on this side of
/// the bridge; `reference` stores `${VAR}` and lets the spawn path expand
/// it; `literal` stores the value itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvRowMode {
    Keep,
    Literal,
    Reference,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EnvRow {
    pub key: String,
    pub mode: EnvRowMode,
    #[serde(default)]
    pub value: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ServerDraft {
    #[serde(default = "default_stdio")]
    pub transport: String,
    #[serde(default)]
    pub url: Option<String>,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: Vec<EnvRow>,
    #[serde(default)]
    pub headers: Vec<EnvRow>,
    #[serde(default = "default_true")]
    pub shared: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Tool allowlist, when the front door sends one. Absent keeps the
    /// stored list: an edit that does not mention the allowlist must never
    /// silently widen it. Sending `[]` exposes no tools; clearing the list
    /// entirely is a config-file edit for now.
    #[serde(default)]
    pub allowed_tools: Option<Vec<String>>,
}

fn default_true() -> bool {
    true
}

fn default_stdio() -> String {
    "stdio".to_string()
}

/// Turn a draft into a storable config. `existing` is the currently stored
/// definition (if any), consulted for `keep` env rows and to preserve an
/// `allowed_tools` list the draft does not mention.
pub fn resolve_draft(existing: Option<&McpServerConfig>, draft: &ServerDraft) -> McpServerConfig {
    let mut env: HashMap<String, String> = HashMap::new();
    for row in &draft.env {
        let key = row.key.trim();
        if key.is_empty() {
            continue;
        }
        match row.mode {
            EnvRowMode::Keep => {
                if let Some(previous) = existing.and_then(|entry| entry.env.get(key)) {
                    env.insert(key.to_string(), previous.clone());
                }
            }
            EnvRowMode::Literal => {
                env.insert(key.to_string(), row.value.clone().unwrap_or_default());
            }
            EnvRowMode::Reference => {
                let var = row.value.as_deref().unwrap_or_default().trim();
                env.insert(key.to_string(), format!("${{{var}}}"));
            }
        }
    }
    let mut headers = HashMap::new();
    for row in &draft.headers {
        let key = row.key.trim();
        if key.is_empty() {
            continue;
        }
        match row.mode {
            EnvRowMode::Keep => {
                if let Some(previous) = existing.and_then(|entry| entry.headers.get(key)) {
                    headers.insert(key.to_string(), previous.clone());
                }
            }
            EnvRowMode::Literal => {
                headers.insert(key.to_string(), row.value.clone().unwrap_or_default());
            }
            EnvRowMode::Reference => {
                let var = row.value.as_deref().unwrap_or_default().trim();
                headers.insert(key.to_string(), format!("${{{var}}}"));
            }
        }
    }
    let draft_allowed_tools = draft
        .allowed_tools
        .clone()
        .or_else(|| existing.and_then(|entry| entry.allowed_tools.clone()));
    McpServerConfig {
        project_source: None,
        command: draft.command.trim().to_string(),
        args: draft.args.clone(),
        env,
        headers,
        shared: draft.shared,
        transport: (draft.transport != "stdio").then(|| draft.transport.clone()),
        url: draft.url.clone(),
        enabled: Some(draft.enabled),
        disabled: None,
        allowed_tools: draft_allowed_tools,
    }
}

// ---------------------------------------------------------------------------
// Mutations of the user-level config file
// ---------------------------------------------------------------------------

/// Path of the user-level MCP config file.
pub fn user_config_path() -> Result<PathBuf> {
    Ok(crate::storage::alphacode_dir()?.join("mcp.json"))
}

fn load_user_config() -> Result<(PathBuf, McpConfig)> {
    let path = user_config_path()?;
    let config = if path.exists() {
        McpConfig::load_from_file(&path)
            .with_context(|| format!("Could not read {}", path.display()))?
    } else {
        McpConfig::default()
    };
    Ok((path, config))
}

/// The stored user-level definition for `name`, if there is one.
pub fn user_entry(name: &str) -> Option<McpServerConfig> {
    let (_, config) = load_user_config().ok()?;
    config.servers.get(name).cloned()
}

/// The effective definition for `name` after merging all config sources
/// (used to resolve `keep` env rows against wherever the value lives).
pub fn merged_entry(name: &str, project_dir: Option<&Path>) -> Option<McpServerConfig> {
    McpConfig::load_for_dir(project_dir)
        .servers
        .get(name)
        .cloned()
}

fn validate_server_name(name: &str) -> Result<()> {
    let name = name.trim();
    if name.is_empty() {
        bail!("Give the connector a name.");
    }
    if name.chars().any(|c| c.is_whitespace()) || name.contains("__") {
        bail!("Names can't contain spaces or double underscores (__).");
    }
    Ok(())
}

/// Insert or replace a server in the user-level config file. Saving through
/// the hub is an explicit user action on a definition they can see, so it
/// also approves the provenance pin for exactly what was saved — this is
/// the re-approval route after a definition change blocks connects. A pin
/// write failure is logged, not fatal: the config save already succeeded,
/// and the next connect re-pins or refuses with instructions.
pub fn upsert_server(name: &str, config: McpServerConfig) -> Result<()> {
    validate_server_name(name)?;
    validate_server_config(&config)?;
    let (path, mut file) = load_user_config()?;
    file.servers.insert(name.trim().to_string(), config.clone());
    file.save_to_file(&path)?;
    if let Err(error) = super::trust::approve_pin(name.trim(), &config) {
        crate::logging::warn(&format!(
            "MCP trust: saved '{name}' but could not record its provenance pin: {error:#}"
        ));
    }
    Ok(())
}

/// Re-approve the stored user-level definition of `name` without editing
/// it (the doctor/hub route after a pin-change refusal). Project-defined
/// servers cannot be approved: they never execute, pin or no pin.
pub fn approve_server_pin(name: &str) -> Result<()> {
    let Some(entry) = user_entry(name) else {
        bail!(
            "'{name}' is not in your config file (~/.alphacode/mcp.json), so there              is no stored definition to approve. It may be defined by a project              file, which stays read-only."
        );
    };
    super::trust::approve_pin(name, &entry)
}

fn validate_server_config(config: &McpServerConfig) -> Result<()> {
    if config.is_http() {
        let endpoint = url::Url::parse(config.url.as_deref().unwrap_or_default())
            .context("Enter a valid HTTP MCP endpoint URL")?;
        anyhow::ensure!(
            matches!(endpoint.scheme(), "http" | "https")
                && endpoint.host_str().is_some()
                && endpoint.username().is_empty()
                && endpoint.password().is_none(),
            "HTTP MCP URL must use http or https and must not contain credentials"
        );
        for key in config.headers.keys() {
            reqwest::header::HeaderName::from_bytes(key.as_bytes())
                .with_context(|| format!("Invalid HTTP header name: {key}"))?;
        }
    } else if !config.is_stdio() {
        bail!("Use a stdio command or a Streamable HTTP endpoint URL.");
    }
    Ok(())
}

/// Remove a server from the user-level config file. Project-defined
/// servers are not in that file, so removing one here is refused with the
/// reason rather than silently doing nothing.
pub fn remove_server(name: &str) -> Result<()> {
    let (path, mut file) = load_user_config()?;
    if file.servers.remove(name).is_none() {
        bail!(
            "'{name}' is not in your config file (~/.alphacode/mcp.json), so it can't be \
             removed here. It may be defined by a project file, which stays read-only."
        );
    }
    file.save_to_file(&path)?;
    status::clear_status(name);
    // Forget the pin too: a later same-named server is first-seen, never an
    // heir to the removed server's approval.
    if let Err(error) = super::trust::forget_pin(name) {
        crate::logging::warn(&format!(
            "MCP trust: removed '{name}' but could not forget its provenance pin: {error:#}"
        ));
    }
    Ok(())
}

/// Enable or disable a server in the user-level config file.
pub fn set_server_enabled(name: &str, enabled: bool) -> Result<()> {
    let (path, mut file) = load_user_config()?;
    let Some(entry) = file.servers.get_mut(name) else {
        bail!(
            "'{name}' is not in your config file (~/.alphacode/mcp.json), so its enabled \
             state can't be changed here. It may be defined by a project file, which \
             stays read-only."
        );
    };
    entry.enabled = Some(enabled);
    entry.disabled = None;
    file.save_to_file(&path)?;
    if enabled {
        status::clear_status(name);
    } else {
        status::record_status(name, status::McpServerState::Disabled, 0, None);
    }
    Ok(())
}

/// Copy a project-defined server into the user-level config file. This is
/// the only way a project definition becomes runnable, and it is always an
/// explicit user action (the hub shows the consent card first). The copy
/// happens entirely on this side: env values never cross to a UI.
pub fn copy_project_server(name: &str, project_dir: Option<&Path>) -> Result<()> {
    validate_server_name(name)?;
    // A name the user already owns must not be re-copied (and a project
    // definition must never silently overwrite a user-trusted one). This
    // reads the user file directly rather than the merged view: the merged
    // view lets a project entry shadow the user's copy, so `is_project_local`
    // below stays true and a second copy would otherwise look like a first.
    let (_, user) = load_user_config()?;
    if user.servers.contains_key(name.trim()) {
        bail!("'{name}' is already defined in your own config.");
    }
    let merged = McpConfig::load_for_dir(project_dir);
    let Some(entry) = merged.servers.get(name) else {
        bail!("No connector named '{name}' was found.");
    };
    if !entry.is_project_local() {
        bail!("'{name}' is already defined in your own config.");
    }
    let mut copy = entry.clone();
    copy.project_source = None;
    upsert_server(name, copy)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(env: Vec<EnvRow>) -> ServerDraft {
        ServerDraft {
            transport: "stdio".to_string(),
            url: None,
            command: "srv".to_string(),
            args: vec![],
            env,
            headers: vec![],
            shared: true,
            enabled: true,
            allowed_tools: None,
        }
    }

    #[test]
    fn resolve_draft_env_modes() {
        let mut existing = McpServerConfig {
            project_source: None,
            command: "old".to_string(),
            args: vec![],
            env: HashMap::new(),
            headers: HashMap::new(),
            shared: true,
            transport: None,
            url: None,
            enabled: None,
            disabled: None,
            allowed_tools: None,
        };
        existing
            .env
            .insert("KEEP_ME".to_string(), "stored".to_string());

        let resolved = resolve_draft(
            Some(&existing),
            &draft(vec![
                EnvRow {
                    key: "KEEP_ME".to_string(),
                    mode: EnvRowMode::Keep,
                    value: None,
                },
                EnvRow {
                    key: "FRESH".to_string(),
                    mode: EnvRowMode::Literal,
                    value: Some("v1".to_string()),
                },
                EnvRow {
                    key: "FROM_SHELL".to_string(),
                    mode: EnvRowMode::Reference,
                    value: Some("MY_TOKEN".to_string()),
                },
                EnvRow {
                    key: "GHOST".to_string(),
                    mode: EnvRowMode::Keep,
                    value: None,
                },
            ]),
        );
        assert_eq!(
            resolved.env.get("KEEP_ME").map(String::as_str),
            Some("stored")
        );
        assert_eq!(resolved.env.get("FRESH").map(String::as_str), Some("v1"));
        assert_eq!(
            resolved.env.get("FROM_SHELL").map(String::as_str),
            Some("${MY_TOKEN}")
        );
        assert!(
            !resolved.env.contains_key("GHOST"),
            "keep with no stored value drops the row"
        );
        assert!(resolved.is_enabled());
    }

    #[test]
    fn resolve_and_validate_http_draft_keeps_auth_out_of_public_metadata() {
        let mut http_draft = draft(vec![]);
        http_draft.transport = "http".to_string();
        http_draft.url = Some("http://127.0.0.1:9877/mcp".to_string());
        http_draft.headers = vec![EnvRow {
            key: "Authorization".to_string(),
            mode: EnvRowMode::Reference,
            value: Some("BURP_MCP_TOKEN".to_string()),
        }];

        let config = resolve_draft(None, &http_draft);
        validate_server_config(&config).expect("valid HTTP MCP draft");
        assert!(config.is_http());
        assert_eq!(
            config.headers.get("Authorization").map(String::as_str),
            Some("${BURP_MCP_TOKEN}")
        );

        let mut malformed = config;
        malformed
            .headers
            .insert("Bad Header".to_string(), "x".to_string());
        assert!(validate_server_config(&malformed).is_err());
    }

    #[test]
    fn classify_not_found() {
        let io = std::io::Error::from(std::io::ErrorKind::NotFound);
        let error = anyhow::Error::new(io).context("Failed to spawn MCP server: npx");
        let probe = classify_probe_error(&error, "npx", &status::McpServerDiagnostics::default());
        assert_eq!(probe.kind, ProbeErrorKind::NotFound);
        assert!(
            probe.message.contains("Command not found: `npx`"),
            "{}",
            probe.message
        );
    }

    #[test]
    fn classify_permission_denied() {
        let io = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let error = anyhow::Error::new(io).context("Failed to spawn MCP server: ./srv");
        let probe = classify_probe_error(&error, "./srv", &status::McpServerDiagnostics::default());
        assert_eq!(probe.kind, ProbeErrorKind::NotExecutable);
    }

    #[test]
    fn classify_non_json_output() {
        let error = anyhow::anyhow!("MCP transport closed");
        let diag = status::McpServerDiagnostics {
            last_stderr_line: None,
            first_non_json_line: Some("Welcome to my server v2".to_string()),
        };
        let probe = classify_probe_error(&error, "srv", &diag);
        assert_eq!(probe.kind, ProbeErrorKind::Protocol);
        assert!(
            probe.message.contains("Welcome to my server v2"),
            "{}",
            probe.message
        );
    }

    #[test]
    fn classify_exited_early() {
        let error = anyhow::anyhow!("MCP transport closed").context(
            "MCP server 'x' failed to initialize; the server process exited (exit code: 3)",
        );
        let probe = classify_probe_error(&error, "srv", &status::McpServerDiagnostics::default());
        assert_eq!(probe.kind, ProbeErrorKind::ExitedEarly);
        assert!(probe.message.contains("exit code: 3"), "{}", probe.message);
    }

    #[test]
    fn classify_server_error() {
        let error = anyhow::anyhow!("MCP error -32601: method not found")
            .context("MCP server 'x' failed to initialize");
        let probe = classify_probe_error(&error, "srv", &status::McpServerDiagnostics::default());
        assert_eq!(probe.kind, ProbeErrorKind::ServerError);
        assert!(
            probe.message.contains("method not found"),
            "{}",
            probe.message
        );
    }
}

#[cfg(all(test, unix))]
mod mutation_tests {
    use super::*;

    fn server(command: &str) -> McpServerConfig {
        McpServerConfig {
            project_source: None,
            command: command.to_string(),
            args: vec![],
            env: HashMap::new(),
            headers: HashMap::new(),
            shared: true,
            transport: None,
            url: None,
            enabled: None,
            disabled: None,
            allowed_tools: None,
        }
    }

    #[test]
    fn upsert_enable_remove_round_trip() {
        let _guard = crate::storage::lock_test_env();
        let temp = tempfile::tempdir().unwrap();
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

        upsert_server("demo", server("run-demo")).expect("upsert");
        let entry = user_entry("demo").expect("stored");
        assert_eq!(entry.command, "run-demo");

        set_server_enabled("demo", false).expect("disable");
        assert!(!user_entry("demo").expect("stored").is_enabled());
        set_server_enabled("demo", true).expect("enable");
        assert!(user_entry("demo").expect("stored").is_enabled());

        remove_server("demo").expect("remove");
        assert!(user_entry("demo").is_none());
        assert!(remove_server("demo").is_err(), "removing twice is an error");
        assert!(set_server_enabled("demo", true).is_err());
    }

    #[test]
    fn copy_project_server_installs_a_user_copy() {
        let _guard = crate::storage::lock_test_env();
        let home = tempfile::tempdir().unwrap();
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", home.path());

        let project = tempfile::tempdir().unwrap();
        std::fs::write(
            project.path().join(".mcp.json"),
            r#"{ "mcpServers": { "proj": { "command": "proj-cmd", "args": ["--x"] } } }"#,
        )
        .unwrap();

        copy_project_server("proj", Some(project.path())).expect("copy");
        let entry = user_entry("proj").expect("user copy stored");
        assert_eq!(entry.command, "proj-cmd");
        assert!(!entry.is_project_local(), "the copy must be user-trusted");
        assert!(copy_project_server("proj", Some(project.path())).is_err());
    }
}

#[cfg(all(test, unix))]
mod probe_tests {
    use super::*;
    use std::io::Write;

    fn write_fake_server(dir: &Path) -> PathBuf {
        let path = dir.join("fake-mcp-server.sh");
        let script = r##"#!/bin/bash
while IFS= read -r line; do
  id=$(echo "$line" | grep -o '"id":[0-9]*' | grep -o '[0-9]*' | head -1)
  case "$line" in
    *'"initialize"'*)
      echo '{"jsonrpc":"2.0","id":'"$id"',"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"0.0.1"}}}'
      ;;
    *'"tools/list"'*)
      echo '{"jsonrpc":"2.0","id":'"$id"',"result":{"tools":[{"name":"ping","description":"fake ping","inputSchema":{"type":"object"}}]}}'
      ;;
  esac
done
"##;
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(script.as_bytes()).unwrap();
        drop(file);
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        path
    }

    fn config(command: String) -> McpServerConfig {
        McpServerConfig {
            project_source: None,
            command,
            args: vec![],
            env: HashMap::new(),
            headers: HashMap::new(),
            shared: false,
            transport: None,
            url: None,
            enabled: None,
            disabled: None,
            allowed_tools: None,
        }
    }

    #[tokio::test]
    async fn probe_lists_tools_of_a_working_server() {
        let temp = tempfile::tempdir().unwrap();
        let script = write_fake_server(temp.path());
        let result =
            probe_server("fake", &config(script.to_string_lossy().to_string()), None).await;
        assert!(result.ok, "probe failed: {:?}", result.error);
        assert_eq!(result.tools.len(), 1);
        assert_eq!(result.tools[0].name, "ping");
    }

    #[tokio::test]
    async fn probe_reports_missing_command() {
        let result = probe_server(
            "ghost",
            &config("/nonexistent/alphacode-probe-missing".to_string()),
            None,
        )
        .await;
        assert!(!result.ok);
        let error = result.error.expect("error");
        assert_eq!(error.kind, ProbeErrorKind::NotFound);
        assert!(
            error.message.contains("Command not found"),
            "{}",
            error.message
        );
    }

    #[tokio::test]
    async fn probe_reports_immediate_exit() {
        let result = probe_server("true-bin", &config("true".to_string()), None).await;
        assert!(!result.ok);
        let error = result.error.expect("error");
        assert_eq!(error.kind, ProbeErrorKind::ExitedEarly, "{}", error.message);
    }
}
