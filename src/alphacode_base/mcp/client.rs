//! MCP Client - handles communication with a single MCP server

use super::protocol::*;
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

type ResponseSenders = HashMap<u64, oneshot::Sender<JsonRpcResponse>>;

struct PendingResponses {
    senders: Mutex<Option<ResponseSenders>>,
    closed: CancellationToken,
}

impl PendingResponses {
    fn new() -> Self {
        Self {
            senders: Mutex::new(Some(HashMap::new())),
            closed: CancellationToken::new(),
        }
    }

    fn register(
        &self,
        id: u64,
        tx: oneshot::Sender<JsonRpcResponse>,
    ) -> Result<PendingResponse<'_>> {
        let mut pending = self
            .senders
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        pending
            .as_mut()
            .context("MCP transport closed")?
            .insert(id, tx);
        Ok(PendingResponse { pending: self, id })
    }

    fn take(&self, id: u64) -> Option<oneshot::Sender<JsonRpcResponse>> {
        self.senders
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_mut()?
            .remove(&id)
    }

    fn close(&self) {
        self.senders
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        self.closed.cancel();
    }
}

struct PendingResponse<'a> {
    pending: &'a PendingResponses,
    id: u64,
}

impl Drop for PendingResponse<'_> {
    fn drop(&mut self) {
        self.pending.take(self.id);
    }
}

/// Shared communication handle for an MCP server.
/// Multiple sessions can hold clones of this and send concurrent requests.
/// Request/response correlation by ID ensures no interference.
#[derive(Clone)]
pub struct McpHandle {
    pub(crate) name: String,
    request_id: Arc<AtomicU64>,
    pending: Arc<PendingResponses>,
    writer_tx: mpsc::Sender<String>,
    server_info: Arc<std::sync::RwLock<Option<ServerInfo>>>,
    capabilities: Arc<std::sync::RwLock<ServerCapabilities>>,
    tools: Arc<std::sync::RwLock<Vec<McpToolDef>>>,
    /// Set when a `notifications/tools/list_changed` arrives while a refresh
    /// is already running, so exactly one follow-up refresh is queued.
    tools_refresh_pending: Arc<AtomicBool>,
    tools_refresh_running: Arc<AtomicBool>,
}

impl McpHandle {
    fn new(name: String, pending: Arc<PendingResponses>, writer_tx: mpsc::Sender<String>) -> Self {
        Self {
            name,
            request_id: Arc::new(AtomicU64::new(1)),
            pending,
            writer_tx,
            server_info: Arc::new(std::sync::RwLock::new(None)),
            capabilities: Arc::new(std::sync::RwLock::new(ServerCapabilities::default())),
            tools: Arc::new(std::sync::RwLock::new(Vec::new())),
            tools_refresh_pending: Arc::new(AtomicBool::new(false)),
            tools_refresh_running: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Real liveness for both transports: the pending-response registry is
    /// closed by the stdio reader/writer on EOF or write failure and by the
    /// HTTP worker on a fatal (session/auth) failure or shutdown. A dead
    /// handle must be evicted and reconnected, never served forever.
    pub fn is_alive(&self) -> bool {
        !self.pending.closed.is_cancelled()
    }

    /// True when both handles talk to the same transport instance, so an
    /// eviction aimed at a dead handle cannot remove its replacement.
    pub fn same_transport(&self, other: &McpHandle) -> bool {
        Arc::ptr_eq(&self.pending, &other.pending)
    }

    /// React to `notifications/tools/list_changed`: refresh the cached tool
    /// list in the background, coalescing bursts into at most one extra run.
    pub fn note_tools_list_changed(&self) {
        if self.tools_refresh_running.swap(true, Ordering::SeqCst) {
            self.tools_refresh_pending.store(true, Ordering::SeqCst);
            return;
        }
        let handle = self.clone();
        tokio::spawn(async move {
            loop {
                if let Err(error) = handle.refresh_tools().await {
                    crate::logging::warn(&format!(
                        "MCP [{}] tools/list refresh after listChanged failed: {error:#}",
                        handle.name
                    ));
                }
                if !handle.tools_refresh_pending.swap(false, Ordering::SeqCst) {
                    handle.tools_refresh_running.store(false, Ordering::SeqCst);
                    // A notification may have raced the flag reset.
                    if handle.tools_refresh_pending.load(Ordering::SeqCst)
                        && !handle.tools_refresh_running.swap(true, Ordering::SeqCst)
                    {
                        handle.tools_refresh_pending.store(false, Ordering::SeqCst);
                        continue;
                    }
                    break;
                }
            }
        });
    }

    /// Send a request and wait for response
    pub async fn request(&self, method: &str, params: Option<Value>) -> Result<JsonRpcResponse> {
        self.request_with_timeout(method, params, std::time::Duration::from_secs(30))
            .await
    }

    async fn request_with_timeout(
        &self,
        method: &str,
        params: Option<Value>,
        timeout: std::time::Duration,
    ) -> Result<JsonRpcResponse> {
        let id = self.request_id.fetch_add(1, Ordering::SeqCst);
        let request = JsonRpcRequest::new(id, method, params);
        let msg = serde_json::to_string(&request)? + "\n";
        let (tx, rx) = oneshot::channel();
        let _pending = self.pending.register(id, tx)?;
        let response = tokio::time::timeout(timeout, async {
            tokio::select! {
                biased;
                _ = self.pending.closed.cancelled() => anyhow::bail!("MCP transport closed"),
                sent = self.writer_tx.send(msg) => sent.context("Failed to send request")?,
            }
            rx.await.context("MCP transport closed before the response")
        })
        .await
        .context("MCP request timed out")??;

        if let Some(err) = &response.error {
            anyhow::bail!("MCP error {}: {}", err.code, err.message);
        }
        if response.result.is_none() {
            anyhow::bail!(
                "MCP server '{}' returned neither result nor error for '{method}'",
                self.name
            );
        }

        Ok(response)
    }

    /// Call a tool
    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<ToolCallResult> {
        let arguments = if arguments.is_null() {
            Value::Object(serde_json::Map::new())
        } else {
            arguments
        };
        let params = ToolCallParams {
            name: name.to_string(),
            arguments,
        };

        let response = self
            .request("tools/call", Some(serde_json::to_value(params)?))
            .await?;

        let result = response.result.context("No result from tool call")?;
        let tool_result: ToolCallResult = serde_json::from_value(result)?;

        Ok(tool_result)
    }

    /// Get the server name
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Get server info
    pub fn server_info(&self) -> Option<ServerInfo> {
        self.server_info
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Get available tools
    pub fn tools(&self) -> Vec<McpToolDef> {
        self.tools
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Refresh the list of available tools, following `nextCursor`
    /// pagination (bounded, and a repeated cursor is an error rather than
    /// an infinite loop).
    pub async fn refresh_tools(&self) -> Result<()> {
        const MAX_PAGES: usize = 100;
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen_cursors = std::collections::HashSet::new();
        for _ in 0..MAX_PAGES {
            let params = cursor
                .as_ref()
                .map(|cursor| serde_json::json!({ "cursor": cursor }));
            let response = self.request("tools/list", params).await?;
            let result = response
                .result
                .context("MCP tools/list returned no result")?;
            let page: ToolsListResult = serde_json::from_value(result)?;
            tools.extend(page.tools);
            match page.next_cursor {
                Some(next) if !next.is_empty() => {
                    anyhow::ensure!(
                        seen_cursors.insert(next.clone()),
                        "MCP tools/list repeated pagination cursor"
                    );
                    cursor = Some(next);
                }
                _ => {
                    *self
                        .tools
                        .write()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = tools;
                    return Ok(());
                }
            }
        }
        anyhow::bail!("MCP tools/list exceeded {MAX_PAGES} pages")
    }
}

/// Whether an environment variable carries a provider or app credential that
/// must not be inherited by a third-party MCP subprocess.
///
/// Explicit `env` entries in the server config are applied after this filter,
/// so a server that genuinely needs a secret can still be given it on purpose
/// (including through `${VAR}` expansion).
fn is_sensitive_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    if upper.starts_with("ALPHACODE_") {
        return true;
    }
    const EXACT: &[&str] = &[
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_SESSION_TOKEN",
        "AWS_SECURITY_TOKEN",
        "AWS_BEARER_TOKEN_BEDROCK",
        "AZURE_OPENAI_API_KEY",
        "GITHUB_TOKEN",
        "GH_TOKEN",
        "COPILOT_GITHUB_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
    ];
    if EXACT.contains(&upper.as_str()) {
        return true;
    }
    const SUFFIXES: &[&str] = &[
        "_API_KEY",
        "_APIKEY",
        "_API_TOKEN",
        "_ACCESS_TOKEN",
        "_AUTH_TOKEN",
        "_TOKEN",
        "_SECRET",
        "_SECRET_KEY",
        "_PRIVATE_KEY",
        "_ACCESS_KEY",
        "_PASSWORD",
        "_PASSWD",
        "_CREDENTIAL",
        "_CREDENTIALS",
    ];
    if SUFFIXES.iter().any(|suffix| upper.ends_with(suffix)) {
        return true;
    }
    // Provider/account credential prefixes whose remaining names are not all
    // covered by the suffix list above.
    const PREFIXES: &[&str] = &[
        "AWS_",
        "AZURE_",
        "OPENAI_",
        "ANTHROPIC_",
        "OPENROUTER_",
        "GEMINI_",
        "GOOGLE_",
        "DEEPSEEK_",
        "GROQ_",
        "XAI_",
        "MISTRAL_",
        "COHERE_",
        "TOGETHER_",
        "PERPLEXITY_",
        "COPILOT_",
        "GITHUB_",
        "GITLAB_",
        "HUGGINGFACE_",
        "HUGGING_FACE_",
        "HF_",
        "MOONSHOT_",
        "ZHIPU_",
        "DASHSCOPE_",
        "FIREWORKS_",
        "CEREBRAS_",
        "SAMBANOVA_",
        "NEBIUS_",
        "CLOUDFLARE_",
    ];
    PREFIXES.iter().any(|prefix| upper.starts_with(prefix))
}

/// Build the environment for an MCP stdio subprocess: inherit the process
/// environment minus provider/app credentials, then apply the server's
/// explicit `env` entries (with `${VAR}` expansion from the process env).
fn child_environment(
    server_name: &str,
    config_env: &HashMap<String, String>,
) -> Result<HashMap<String, String>> {
    let mut env: HashMap<String, String> = std::env::vars()
        .filter(|(key, _)| !is_sensitive_env_name(key))
        .collect();
    for (key, value) in config_env {
        env.insert(key.clone(), expand_env_value(server_name, key, value)?);
    }
    Ok(env)
}

/// Expand `${NAME}` references in a config env value from the process
/// environment, so users can keep secrets in their shell instead of in
/// `mcp.json` (the connectors hub's "reference" env rows store this form).
/// A literal value without references is returned untouched. An undefined
/// variable is a named error, never a silent empty string.
fn expand_env_value(server: &str, key: &str, value: &str) -> Result<String> {
    if !value.contains("${") {
        return Ok(value.to_string());
    }
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            // Unterminated reference: keep the remainder literally.
            out.push_str("${");
            out.push_str(after);
            return Ok(out);
        };
        let name = &after[..end];
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            // Not a well-formed reference; keep it literally.
            out.push_str("${");
            out.push_str(&after[..=end]);
        } else {
            let resolved = std::env::var(name).map_err(|_| {
                anyhow::anyhow!(
                    "Environment variable {name} is not set (referenced by MCP server \
                     '{server}' in env '{key}')"
                )
            })?;
            out.push_str(&resolved);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Classify one inbound JSON-RPC message. Returns true when it was a
/// response delivered to a pending caller.
///
/// Server-initiated *requests* (they carry both `method` and `id`) must
/// never be matched against pending client requests: ids are chosen
/// independently by each side, so a server request with id N would steal
/// the response slot of our request N. `ping` is answered; anything else
/// gets a JSON-RPC method-not-found error. Notifications are handled
/// (tools/list_changed) or logged and dropped.
fn dispatch_incoming(
    value: Value,
    pending: &PendingResponses,
    writer_tx: &mpsc::Sender<String>,
    handle: Option<&McpHandle>,
    server_name: &str,
) -> bool {
    if let Some(method) = value.get("method").and_then(Value::as_str) {
        match value.get("id") {
            Some(id) if !id.is_null() => {
                let reply = if method == "ping" {
                    serde_json::json!({"jsonrpc": "2.0", "id": id, "result": {}})
                } else {
                    serde_json::json!({
                        "jsonrpc": "2.0", "id": id,
                        "error": {"code": -32601,
                                  "message": format!("method not supported by client: {method}")}
                    })
                };
                let _ = writer_tx.try_send(reply.to_string() + "\n");
            }
            _ => {
                if method == "notifications/tools/list_changed" {
                    if let Some(handle) = handle {
                        handle.note_tools_list_changed();
                    }
                } else {
                    crate::logging::debug(&format!("MCP [{server_name}] notification: {method}"));
                }
            }
        }
        return false;
    }
    match serde_json::from_value::<JsonRpcResponse>(value) {
        Ok(response) => match response.id {
            Some(id) => match pending.take(id) {
                Some(tx) => {
                    let _ = tx.send(response);
                    true
                }
                None => false,
            },
            None => false,
        },
        Err(_) => false,
    }
}

/// Windows spawn plan for `.cmd`/`.bat` shims (npx, npm, yarn, pnpm, bunx):
/// CreateProcess only runs real executables, so those must go through
/// `cmd /c`. Returns the replacement (program, args), or `None` to spawn
/// directly. Refuses to wrap when the command itself contains whitespace or
/// quotes, where cmd.exe re-quoting could change what runs.
#[cfg(any(windows, test))]
pub(crate) fn windows_spawn_plan(command: &str, args: &[String]) -> Option<(String, Vec<String>)> {
    if command.chars().any(|c| c.is_whitespace() || c == '"') {
        return None;
    }
    let base = command
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(command)
        .to_ascii_lowercase();
    let stem = base
        .strip_suffix(".cmd")
        .or_else(|| base.strip_suffix(".bat"))
        .unwrap_or(&base);
    let is_shim = base.ends_with(".cmd")
        || base.ends_with(".bat")
        || matches!(stem, "npx" | "npm" | "yarn" | "pnpm" | "bunx");
    if !is_shim {
        return None;
    }
    let mut wrapped = vec!["/C".to_string(), command.to_string()];
    wrapped.extend(args.iter().cloned());
    Some(("cmd".to_string(), wrapped))
}

/// Feed one SSE line (without its trailing newline) into the pending
/// `data:` accumulator. Returns the joined payload when a blank line
/// completes an event.
fn process_sse_line(line: &str, data_lines: &mut Vec<String>) -> Option<String> {
    if let Some(data) = line.strip_prefix("data:") {
        data_lines.push(data.trim_start().to_string());
        None
    } else if line.is_empty() && !data_lines.is_empty() {
        let data = data_lines.join("\n");
        data_lines.clear();
        Some(data)
    } else {
        None
    }
}

#[cfg(test)]
mod sse_line_tests {
    use super::process_sse_line;

    #[test]
    fn data_lines_join_until_blank_line() {
        let mut data_lines = Vec::new();
        assert_eq!(process_sse_line("event: message", &mut data_lines), None);
        assert_eq!(
            process_sse_line("data: {\"jsonrpc\":", &mut data_lines),
            None
        );
        assert_eq!(process_sse_line("data: \"2.0\"}", &mut data_lines), None);
        assert_eq!(
            process_sse_line("", &mut data_lines),
            Some("{\"jsonrpc\":\n\"2.0\"}".to_string())
        );
        assert!(data_lines.is_empty());
        assert_eq!(process_sse_line(": keepalive", &mut data_lines), None);
        assert_eq!(process_sse_line("", &mut data_lines), None);
    }
}

/// Read either the ordinary JSON response or the first matching response from
/// a Streamable HTTP SSE body. Stop as soon as this request's response arrives;
/// servers may keep the SSE connection open for later notifications.
async fn read_http_response(
    response: reqwest::Response,
    expected_id: Option<u64>,
    pending: &PendingResponses,
    writer_tx: &mpsc::Sender<String>,
    handle: &McpHandle,
) -> Result<Option<JsonRpcResponse>> {
    let is_sse = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.to_ascii_lowercase().starts_with("text/event-stream"));
    if !is_sse {
        let body = response
            .text()
            .await
            .context("Could not read MCP HTTP response")?;
        return serde_json::from_str::<JsonRpcResponse>(&body)
            .map(Some)
            .context("MCP HTTP response was not valid JSON-RPC");
    }

    use futures::StreamExt;
    const MAX_SSE_BYTES: usize = 16 * 1024 * 1024;
    let mut stream = response.bytes_stream();
    let mut buffer: Vec<u8> = Vec::new();
    // Bytes before this offset have already been scanned for '\n'; the
    // trailing partial line carries over between chunks without rescanning it.
    let mut scan_from = 0usize;
    let mut data_lines = Vec::new();
    let mut total_bytes = 0usize;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("Could not read MCP HTTP event stream")?;
        total_bytes = total_bytes.saturating_add(chunk.len());
        anyhow::ensure!(
            total_bytes <= MAX_SSE_BYTES,
            "MCP HTTP event stream exceeded 16 MiB"
        );
        buffer.extend_from_slice(&chunk);

        let mut line_start = 0usize;
        let mut scan = scan_from;
        while let Some(relative) = buffer[scan..].iter().position(|&byte| byte == b'\n') {
            let newline = scan + relative;
            let line_text = String::from_utf8_lossy(&buffer[line_start..newline]);
            let line = line_text.trim_end_matches(['\r', '\n']);
            line_start = newline + 1;
            scan = line_start;
            let Some(data) = process_sse_line(line, &mut data_lines) else {
                continue;
            };
            if let Ok(value) = serde_json::from_str::<Value>(&data) {
                let is_ours = value.get("method").is_none()
                    && (expected_id.is_none()
                        || value.get("id").and_then(Value::as_u64) == expected_id);
                if is_ours {
                    if let Ok(parsed) = serde_json::from_value::<JsonRpcResponse>(value) {
                        return Ok(Some(parsed));
                    }
                } else {
                    // Server request/notification interleaved in the stream:
                    // handle it without stealing this request's response.
                    dispatch_incoming(value, pending, writer_tx, Some(handle), &handle.name);
                }
            }
        }
        if line_start > 0 {
            buffer.drain(..line_start);
        }
        scan_from = buffer.len();
    }
    if !buffer.is_empty() {
        let trailing = String::from_utf8_lossy(&buffer);
        let trailing = trailing.trim_end_matches(['\r', '\n']);
        if let Some(data) = trailing.strip_prefix("data:") {
            data_lines.push(data.trim_start().to_string());
        }
    }
    if !data_lines.is_empty() {
        let data = data_lines.join("\n");
        if let Ok(value) = serde_json::from_str::<Value>(&data) {
            let is_ours = value.get("method").is_none()
                && (expected_id.is_none()
                    || value.get("id").and_then(Value::as_u64) == expected_id);
            if is_ours {
                if let Ok(parsed) = serde_json::from_value::<JsonRpcResponse>(value) {
                    return Ok(Some(parsed));
                }
            } else {
                dispatch_incoming(value, pending, writer_tx, Some(handle), &handle.name);
            }
        }
    }
    anyhow::bail!("MCP HTTP event stream ended before the matching response arrived")
}

/// MCP Client - owns the child process and provides shared handles.
/// Only one McpClient exists per MCP server process, but many McpHandle
/// clones can be distributed to different sessions.
pub struct McpClient {
    handle: McpHandle,
    child: Option<Child>,
    http_session: Option<HttpSession>,
}

struct HttpSession {
    client: reqwest::Client,
    endpoint: String,
    headers: reqwest::header::HeaderMap,
    session_id: Arc<tokio::sync::RwLock<Option<String>>>,
}

impl McpClient {
    /// Connect to an MCP server, inheriting the current process working directory
    pub async fn connect(name: String, config: &McpServerConfig) -> Result<Self> {
        Self::connect_in_dir(name, config, None).await
    }

    /// Connect to an MCP server, optionally running it in `working_dir`.
    ///
    /// The working directory is only applied when it exists; otherwise the
    /// subprocess falls back to inheriting the current process cwd (issue #557).
    pub async fn connect_in_dir(
        name: String,
        config: &McpServerConfig,
        working_dir: Option<&std::path::Path>,
    ) -> Result<Self> {
        Self::connect_inner(name, config, working_dir, true).await
    }

    /// Probe connect for the admin hub's explicit "Test" action: the user is
    /// trying a draft they just typed, before saving it, so the provenance
    /// pin (which guards the *saved* definition) must not block the test —
    /// and the probe must not record a pin either. Saving the draft is what
    /// approves it (see `admin::upsert_server`). Project-local definitions
    /// stay blocked even here.
    pub(crate) async fn connect_in_dir_for_probe(
        name: String,
        config: &McpServerConfig,
        working_dir: Option<&std::path::Path>,
    ) -> Result<Self> {
        Self::connect_inner(name, config, working_dir, false).await
    }

    async fn connect_inner(
        name: String,
        config: &McpServerConfig,
        working_dir: Option<&std::path::Path>,
        enforce_pin: bool,
    ) -> Result<Self> {
        config.ensure_connection_allowed()?;
        if enforce_pin {
            // Provenance pinning: first sight records, a changed definition
            // is refused before anything spawns or any request is sent.
            super::trust::enforce_pin(&name, config)?;
        }
        if config.is_http() {
            return Self::connect_http(name, config).await;
        }
        anyhow::ensure!(config.is_stdio(), "Unsupported MCP transport configuration");
        let working_dir = working_dir.filter(|dir| dir.is_dir());
        crate::logging::info(&format!(
            "MCP: Connecting to '{}' ({} arguments) cwd={:?}",
            name,
            config.args.len(),
            working_dir
        ));

        let env = child_environment(&name, &config.env)?;

        // On Windows, npx/npm-style .cmd shims cannot be CreateProcess'd
        // directly; route them through cmd /c (see windows_spawn_plan).
        let (program, program_args) = {
            #[cfg(windows)]
            {
                windows_spawn_plan(&config.command, &config.args)
                    .unwrap_or_else(|| (config.command.clone(), config.args.clone()))
            }
            #[cfg(not(windows))]
            {
                (config.command.clone(), config.args.clone())
            }
        };
        let mut command = Command::new(&program);
        crate::alphacode_base::platform::hide_helper_console(command.as_std_mut());
        // Own process group so shutdown can kill the whole tree (wrapper
        // scripts spawn the real server as a grandchild).
        #[cfg(unix)]
        command.process_group(0);
        command
            .args(&program_args)
            .envs(&env)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = working_dir {
            command.current_dir(dir);
        }
        let mut child = command
            .spawn()
            .with_context(|| format!("Failed to spawn MCP server: {}", config.command))?;

        let stdin = child.stdin.take().context("No stdin")?;
        let stdout = child.stdout.take().context("No stdout")?;
        let stderr = child.stderr.take().context("No stderr")?;

        // Spawn stderr reader. Lines are logged, and the last one is kept
        // in the status store: it is the single most useful debugging fact
        // when a server will not start, and it used to exist only in logs.
        let server_name = name.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) => break,
                    Ok(_) => {
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            crate::logging::warn(&format!(
                                "MCP [{}] stderr: {}",
                                server_name, trimmed
                            ));
                            super::status::note_stderr_line(&server_name, trimmed);
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        // Setup channels
        let pending = Arc::new(PendingResponses::new());
        let (writer_tx, mut writer_rx) = mpsc::channel::<String>(32);

        // Spawn writer task
        let mut stdin = stdin;
        let pending_writer = Arc::clone(&pending);
        tokio::spawn(async move {
            tokio::select! {
                _ = pending_writer.closed.cancelled() => {}
                () = async {
                    while let Some(msg) = writer_rx.recv().await {
                        if stdin.write_all(msg.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                            break;
                        }
                    }
                } => {}
            }
            pending_writer.close();
        });

        let handle = McpHandle::new(name.clone(), Arc::clone(&pending), writer_tx.clone());

        // Spawn reader task
        let pending_clone = Arc::clone(&pending);
        let reader_name = name.clone();
        let reader_handle = handle.clone();
        let reader_writer = writer_tx.clone();
        let mut reader = BufReader::new(stdout);
        tokio::spawn(async move {
            let mut line = String::new();
            loop {
                line.clear();
                let read = tokio::select! {
                    _ = pending_clone.closed.cancelled() => break,
                    read = reader.read_line(&mut line) => read,
                };
                match read {
                    Ok(0) => {
                        crate::logging::debug(&format!("MCP [{}]: stdout EOF", reader_name));
                        break;
                    }
                    Ok(_) => {
                        if let Ok(value) = serde_json::from_str::<Value>(&line) {
                            dispatch_incoming(
                                value,
                                &pending_clone,
                                &reader_writer,
                                Some(&reader_handle),
                                &reader_name,
                            );
                        } else {
                            let trimmed = line.trim();
                            if !trimmed.is_empty() {
                                crate::logging::debug(&format!(
                                    "MCP [{}] non-JSON output: {}",
                                    reader_name, trimmed
                                ));
                                super::status::note_non_json_line(&reader_name, trimmed);
                            }
                        }
                    }
                    Err(e) => {
                        crate::logging::warn(&format!("MCP [{}] read error: {}", reader_name, e));
                        break;
                    }
                }
            }
            pending_clone.close();
        });

        let mut client = Self {
            handle,
            child: Some(child),
            http_session: None,
        };

        if let Err(error) = client.initialize().await {
            let note = client.exit_note().await;
            return Err(error)
                .with_context(|| format!("MCP server '{}' failed to initialize{}", name, note));
        }

        if let Err(error) = client.handle.refresh_tools().await {
            let note = client.exit_note().await;
            return Err(error)
                .with_context(|| format!("MCP server '{}' failed to list tools{}", name, note));
        }

        crate::logging::info(&format!(
            "MCP: Connected to '{}' with {} tools",
            name,
            client.handle.tools().len()
        ));

        Ok(client)
    }

    /// Connect to an MCP Streamable HTTP endpoint. The writer channel remains
    /// the single request path used by stdio, so pending response correlation,
    /// tool calls, and shared handles behave identically for both transports.
    async fn connect_http(name: String, config: &McpServerConfig) -> Result<Self> {
        let endpoint = config
            .url
            .as_deref()
            .context("HTTP MCP server URL is missing")?;
        let parsed = url::Url::parse(endpoint).context("Invalid HTTP MCP server URL")?;
        anyhow::ensure!(
            matches!(parsed.scheme(), "http" | "https")
                && parsed.host_str().is_some()
                && parsed.username().is_empty()
                && parsed.password().is_none(),
            "HTTP MCP URL must use http or https and must not contain credentials"
        );
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(std::time::Duration::from_secs(10))
            .build()
            .context("Could not create MCP HTTP client")?;
        let mut headers = reqwest::header::HeaderMap::new();
        for (key, value) in &config.headers {
            let name = reqwest::header::HeaderName::from_bytes(key.as_bytes())
                .with_context(|| format!("Invalid MCP HTTP header name: {key}"))?;
            let value = expand_env_value(name.as_ref(), "header", value)?;
            let value = reqwest::header::HeaderValue::from_str(&value)
                .with_context(|| format!("Invalid value for MCP HTTP header: {key}"))?;
            headers.insert(name, value);
        }
        let session_id = Arc::new(tokio::sync::RwLock::new(None::<String>));
        let pending = Arc::new(PendingResponses::new());
        let (writer_tx, mut writer_rx) = mpsc::channel::<String>(32);
        let handle = McpHandle::new(name.clone(), Arc::clone(&pending), writer_tx.clone());
        let worker_pending = Arc::clone(&pending);
        let worker_session = Arc::clone(&session_id);
        let worker_name = name.clone();
        let endpoint = parsed.to_string();
        let worker_endpoint = endpoint.clone();
        let worker_client = client.clone();
        let worker_headers = headers.clone();
        let worker_handle = handle.clone();
        let worker_writer = writer_tx.clone();
        tokio::spawn(async move {
            // Deliver a JSON-RPC error to exactly one waiting caller. A
            // single failed/hung HTTP call must not close the transport for
            // every session; only session/auth death (404/401/403) does,
            // which makes the handle report not-alive so the pool evicts
            // and reconnects it.
            let deliver_error = |pending: &PendingResponses, id: Option<u64>, message: String| {
                if let Some(id) = id
                    && let Some(sender) = pending.take(id)
                {
                    let _ = sender.send(JsonRpcResponse {
                        jsonrpc: "2.0".to_string(),
                        id: Some(id),
                        result: None,
                        error: Some(JsonRpcError {
                            code: -32603,
                            message,
                            data: None,
                        }),
                    });
                }
            };
            // Bounded parallelism: sessions sharing this server no longer
            // serialize behind one another (or behind one hung call).
            let in_flight = Arc::new(tokio::sync::Semaphore::new(8));
            while let Some(message) = writer_rx.recv().await {
                if worker_pending.closed.is_cancelled() {
                    break;
                }
                let request: Value = match serde_json::from_str(&message) {
                    Ok(request) => request,
                    Err(error) => {
                        crate::logging::warn(&format!(
                            "MCP [{worker_name}] invalid outgoing JSON: {error}"
                        ));
                        continue;
                    }
                };
                let id = request.get("id").and_then(Value::as_u64);
                let Ok(permit) = Arc::clone(&in_flight).acquire_owned().await else {
                    break;
                };
                let worker_pending = Arc::clone(&worker_pending);
                let worker_session = Arc::clone(&worker_session);
                let worker_client = worker_client.clone();
                let worker_headers = worker_headers.clone();
                let worker_endpoint = worker_endpoint.clone();
                let worker_name = worker_name.clone();
                let worker_handle = worker_handle.clone();
                let worker_writer = worker_writer.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let mut call = worker_client
                        .post(&worker_endpoint)
                        .headers(worker_headers.clone())
                        .header(
                            reqwest::header::ACCEPT,
                            "application/json, text/event-stream",
                        )
                        .header("MCP-Protocol-Version", PROTOCOL_VERSION)
                        .json(&request);
                    if let Some(session) = worker_session.read().await.as_deref() {
                        call = call.header("Mcp-Session-Id", session);
                    }
                    // Bound the whole exchange (send + body/SSE read). Without
                    // this one hung call wedges the serial worker forever and
                    // every later call queues behind it.
                    let exchange = async {
                        let response = call.send().await.map_err(|error| {
                            (false, format!("MCP HTTP request failed: {error}"))
                        })?;
                        if let Some(session) = response.headers().get("Mcp-Session-Id")
                            && let Ok(session) = session.to_str()
                        {
                            *worker_session.write().await = Some(session.to_string());
                        }
                        if matches!(
                            response.status(),
                            reqwest::StatusCode::ACCEPTED | reqwest::StatusCode::NO_CONTENT
                        ) {
                            return Ok(None);
                        }
                        if !response.status().is_success() {
                            let status = response.status();
                            let fatal = matches!(
                                status,
                                reqwest::StatusCode::NOT_FOUND
                                    | reqwest::StatusCode::UNAUTHORIZED
                                    | reqwest::StatusCode::FORBIDDEN
                            );
                            let body = response.text().await.unwrap_or_default();
                            return Err((
                                fatal,
                                format!(
                                    "MCP HTTP status {status}: {}",
                                    crate::util::truncate_str(&body, 512)
                                ),
                            ));
                        }
                        read_http_response(
                            response,
                            id,
                            &worker_pending,
                            &worker_writer,
                            &worker_handle,
                        )
                        .await
                        .map_err(|error| (false, format!("{error:#}")))
                    };
                    match tokio::time::timeout(std::time::Duration::from_secs(35), exchange).await {
                        Ok(Ok(Some(response))) => {
                            if let Some(response_id) = response.id
                                && let Some(sender) = worker_pending.take(response_id)
                            {
                                let _ = sender.send(response);
                            }
                        }
                        Ok(Ok(None)) => {}
                        Ok(Err((fatal, message))) => {
                            crate::logging::warn(&format!("MCP [{worker_name}] {message}"));
                            deliver_error(&worker_pending, id, message);
                            if fatal {
                                worker_pending.close();
                            }
                        }
                        Err(_) => {
                            crate::logging::warn(&format!(
                                "MCP [{worker_name}] HTTP exchange timed out after 35s"
                            ));
                            deliver_error(
                                &worker_pending,
                                id,
                                "MCP HTTP request timed out".to_string(),
                            );
                        }
                    }
                });
            }
            worker_pending.close();
        });

        let http_session = HttpSession {
            client,
            endpoint: endpoint.clone(),
            headers,
            session_id,
        };
        let mut client = Self {
            handle,
            child: None,
            http_session: Some(http_session),
        };
        if let Err(error) = client.initialize().await {
            return Err(error)
                .with_context(|| format!("MCP HTTP server '{name}' failed to initialize"));
        }
        if let Err(error) = client.handle.refresh_tools().await {
            return Err(error)
                .with_context(|| format!("MCP HTTP server '{name}' failed to list tools"));
        }
        crate::logging::info(&format!(
            "MCP: Connected to HTTP server '{}' with {} tools",
            name,
            client.handle.tools().len()
        ));
        Ok(client)
    }

    pub fn is_alive(&self) -> bool {
        self.handle.is_alive()
    }

    /// Get a shareable handle to this client
    pub fn handle(&self) -> McpHandle {
        self.handle.clone()
    }

    /// Initialize the MCP connection
    async fn initialize(&mut self) -> Result<()> {
        let params = InitializeParams {
            protocol_version: PROTOCOL_VERSION.to_string(),
            capabilities: ClientCapabilities::default(),
            client_info: ClientInfo {
                name: "alphacode".to_string(),
                version: crate::alphacode_build_meta::pkg_version().to_string(),
            },
        };

        let response = self
            .handle
            .request("initialize", Some(serde_json::to_value(params)?))
            .await?;

        let result = response
            .result
            .context("MCP initialize returned no result")?;
        let init_result: InitializeResult = serde_json::from_value(result)?;
        if !SUPPORTED_PROTOCOL_VERSIONS.contains(&init_result.protocol_version.as_str()) {
            crate::logging::warn(&format!(
                "MCP [{}] negotiated unsupported protocolVersion '{}' (supported: {}); continuing",
                self.handle.name,
                init_result.protocol_version,
                SUPPORTED_PROTOCOL_VERSIONS.join(", ")
            ));
        }
        *self
            .handle
            .server_info
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = init_result.server_info;
        *self
            .handle
            .capabilities
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = init_result.capabilities;

        // Send initialized notification (no id: it is not a request).
        let notif = JsonRpcNotification::new("notifications/initialized", None);
        let msg = serde_json::to_string(&notif)? + "\n";
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            self.handle.writer_tx.send(msg),
        )
        .await
        .context("MCP initialized notification timed out")??;

        Ok(())
    }

    /// If the server process has already exited, a short note saying so
    /// (with its exit status) for error context; empty while it runs.
    /// Polls briefly: a process that just closed its stdout may need a
    /// moment before `try_wait` can reap it.
    async fn exit_note(&mut self) -> String {
        let Some(child) = self.child.as_mut() else {
            return String::new();
        };
        for _ in 0..10 {
            match child.try_wait() {
                Ok(Some(status)) => {
                    return format!("; the server process exited ({status})");
                }
                Ok(None) => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
                Err(_) => break,
            }
        }
        String::new()
    }

    /// Check if server is still running
    pub fn is_running(&mut self) -> bool {
        if !self.handle.is_alive() {
            return false;
        }
        let Some(child) = self.child.as_mut() else {
            // HTTP: liveness is the transport state above, not always-true.
            return self.http_session.is_some();
        };
        match child.try_wait() {
            Ok(None) => true,
            Ok(Some(_)) => false,
            Err(_) => false,
        }
    }

    /// Shutdown the server
    pub async fn shutdown(&mut self) {
        if self.http_session.is_none() {
            let _ = self
                .handle
                .writer_tx
                .try_send("{\"jsonrpc\":\"2.0\",\"method\":\"shutdown\"}\n".to_string());
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }

        if let Some(session) = self.http_session.take()
            && let Some(session_id) = session.session_id.read().await.clone()
        {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                session
                    .client
                    .delete(&session.endpoint)
                    .headers(session.headers)
                    .header("Mcp-Session-Id", session_id)
                    .header("MCP-Protocol-Version", PROTOCOL_VERSION)
                    .send(),
            )
            .await;
        }

        self.handle.pending.close();
        if let Some(child) = self.child.as_mut() {
            kill_child_tree(child).await;
        }
    }

    // === Legacy compatibility methods that delegate to handle ===

    pub fn name(&self) -> &str {
        &self.handle.name
    }

    pub fn server_info(&self) -> Option<ServerInfo> {
        self.handle.server_info()
    }

    pub fn tools(&self) -> Vec<McpToolDef> {
        self.handle.tools()
    }

    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<ToolCallResult> {
        self.handle.call_tool(name, arguments).await
    }

    pub async fn refresh_tools(&self) -> Result<()> {
        self.handle.refresh_tools().await
    }
}

/// Kill a stdio server and its descendants. Unix servers run in their own
/// process group (see spawn), Windows goes through taskkill /T. Killing
/// only the direct child orphans wrapper grandchildren (npx -> node).
async fn kill_child_tree(child: &mut Child) {
    if let Some(pid) = child.id() {
        #[cfg(unix)]
        {
            let _ = crate::alphacode_base::platform::signal_detached_process_group(pid, 15);
            for _ in 0..10 {
                match child.try_wait() {
                    Ok(Some(_)) => return,
                    _ => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
                }
            }
            let _ = crate::alphacode_base::platform::signal_detached_process_group(pid, 9);
        }
        #[cfg(windows)]
        {
            let _ = crate::alphacode_base::platform::signal_detached_process_group(pid, 9);
        }
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

impl Drop for McpClient {
    fn drop(&mut self) {
        self.handle.pending.close();
        // Synchronous best-effort tree kill: kill_on_drop only reaches the
        // direct child, which orphans wrapper grandchildren on eviction.
        if let Some(child) = self.child.as_mut()
            && let Some(pid) = child.id()
        {
            let _ = crate::alphacode_base::platform::signal_detached_process_group(pid, 9);
        }
    }
}

#[cfg(test)]
mod request_tests {
    use super::*;
    use std::time::Duration;

    fn handle() -> (McpHandle, mpsc::Receiver<String>) {
        let (tx, rx) = mpsc::channel(1);
        (
            McpHandle::new("test".into(), Arc::new(PendingResponses::new()), tx),
            rx,
        )
    }

    #[tokio::test]
    async fn aborting_a_request_discards_its_response_slot() {
        let (handle, mut receiver) = handle();
        let caller = handle.clone();
        let task = tokio::spawn(async move { caller.request("tools/list", None).await });
        let message = receiver.recv().await.unwrap();
        let id = serde_json::from_str::<Value>(&message).unwrap()["id"]
            .as_u64()
            .unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(handle.pending.take(id).is_none());
    }

    #[tokio::test]
    async fn request_timeout_includes_writer_backpressure_and_cleans_up() {
        let (handle, mut receiver) = handle();
        handle.writer_tx.try_send("already queued".into()).unwrap();
        let error = handle
            .request_with_timeout("tools/list", None, Duration::ZERO)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("timed out"));
        assert!(handle.pending.take(1).is_none());
        assert_eq!(receiver.try_recv().unwrap(), "already queued");
        assert!(receiver.try_recv().is_err());
    }

    #[tokio::test]
    async fn closed_transport_wakes_pending_calls_and_rejects_new_ones() {
        let (handle, mut receiver) = handle();
        let caller = handle.clone();
        let task = tokio::spawn(async move { caller.request("tools/list", None).await });
        receiver.recv().await.unwrap();
        handle.pending.close();
        let error = tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("transport closed"));
        assert!(
            handle
                .request("tools/list", None)
                .await
                .unwrap_err()
                .to_string()
                .contains("transport closed")
        );
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;

    #[tokio::test]
    async fn server_initiated_request_does_not_steal_pending_response() {
        let (tx, mut rx) = mpsc::channel(4);
        let pending = Arc::new(PendingResponses::new());
        let (resp_tx, resp_rx) = oneshot::channel();
        let _slot = pending.register(7, resp_tx).unwrap();
        // Server sends its own request reusing id 7, plus a ping.
        let handled = dispatch_incoming(
            serde_json::json!({"jsonrpc":"2.0","id":7,"method":"roots/list"}),
            &pending,
            &tx,
            None,
            "srv",
        );
        assert!(!handled);
        let reply: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
        assert_eq!(reply["error"]["code"], -32601);
        assert_eq!(reply["id"], 7);
        // Our pending slot survived and still receives the real response.
        assert!(dispatch_incoming(
            serde_json::json!({"jsonrpc":"2.0","id":7,"result":{"ok":true}}),
            &pending,
            &tx,
            None,
            "srv",
        ));
        assert!(resp_rx.await.unwrap().result.is_some());
        // ping is answered, notifications are dropped silently.
        dispatch_incoming(
            serde_json::json!({"jsonrpc":"2.0","id":9,"method":"ping"}),
            &pending,
            &tx,
            None,
            "srv",
        );
        let reply: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
        assert_eq!(reply["result"], serde_json::json!({}));
    }

    #[test]
    fn windows_shims_route_through_cmd() {
        let args = vec!["-y".to_string(), "pkg".to_string()];
        assert_eq!(
            windows_spawn_plan("npx", &args),
            Some((
                "cmd".into(),
                vec!["/C".into(), "npx".into(), "-y".into(), "pkg".into()]
            ))
        );
        assert!(windows_spawn_plan(r"C:\tools\server.cmd", &args).is_some());
        assert_eq!(windows_spawn_plan("node", &args), None);
        assert_eq!(windows_spawn_plan("my server.cmd", &args), None);
    }

    #[tokio::test]
    async fn refresh_tools_follows_pagination() {
        let (tx, mut rx) = mpsc::channel(4);
        let pending = Arc::new(PendingResponses::new());
        let handle = McpHandle::new("test".into(), Arc::clone(&pending), tx);
        let responder = tokio::spawn(async move {
            for page in 0..2 {
                let msg = rx.recv().await.unwrap();
                let req: Value = serde_json::from_str(&msg).unwrap();
                if page == 0 {
                    assert!(req.get("params").is_none());
                } else {
                    assert_eq!(req["params"]["cursor"], "next-1");
                }
                let result = if page == 0 {
                    serde_json::json!({"tools":[{"name":"a","inputSchema":{}}],"nextCursor":"next-1"})
                } else {
                    serde_json::json!({"tools":[{"name":"b","inputSchema":{}}]})
                };
                dispatch_incoming(
                    serde_json::json!({"jsonrpc":"2.0","id":req["id"],"result":result}),
                    &pending,
                    &mpsc::channel(1).0,
                    None,
                    "test",
                );
            }
        });
        handle.refresh_tools().await.unwrap();
        responder.await.unwrap();
        let names: Vec<_> = handle.tools().iter().map(|t| t.name.clone()).collect();
        assert_eq!(names, ["a", "b"]);
    }
}

#[cfg(test)]
mod env_expansion_tests {
    use super::{child_environment, expand_env_value, is_sensitive_env_name};

    #[test]
    fn provider_credentials_are_not_inherited_but_platform_vars_are() {
        for secret in [
            "OPENAI_API_KEY",
            "ANTHROPIC_API_KEY",
            "OPENROUTER_API_KEY",
            "GEMINI_API_KEY",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_BEARER_TOKEN_BEDROCK",
            "GITHUB_TOKEN",
            "ALPHACODE_HOME",
            "ALPHACODE_MODEL",
        ] {
            assert!(
                is_sensitive_env_name(secret),
                "{secret} must not be inherited by an MCP subprocess"
            );
        }
        for safe in [
            "PATH",
            "HOME",
            "SYSTEMROOT",
            "TEMP",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "NO_PROXY",
            "SSL_CERT_FILE",
            "LANG",
            "TERM",
        ] {
            assert!(!is_sensitive_env_name(safe), "{safe} must stay inherited");
        }
    }

    #[test]
    fn explicit_server_env_is_still_applied_after_filtering() {
        let mut explicit = std::collections::HashMap::new();
        explicit.insert("MY_SERVICE_KEY".to_string(), "value".to_string());
        let env = child_environment("srv", &explicit).expect("env");
        assert_eq!(env.get("MY_SERVICE_KEY").map(String::as_str), Some("value"));
        // Inherited provider keys are absent even though the parent sets them.
        let parent_secret = "ALPHACODE_TEST_MCP_OPENAI_API_KEY";
        crate::alphacode_core::env::set_var(parent_secret, "fixture-secret");
        let env = child_environment("srv", &explicit).expect("env");
        assert!(!env.contains_key(parent_secret));
        crate::alphacode_core::env::remove_var(parent_secret);
    }

    #[test]
    fn literal_values_pass_through() {
        assert_eq!(expand_env_value("s", "K", "plain").unwrap(), "plain");
        assert_eq!(expand_env_value("s", "K", "costs $5").unwrap(), "costs $5");
        assert_eq!(
            expand_env_value("s", "K", "${unterminated").unwrap(),
            "${unterminated"
        );
    }

    #[test]
    fn references_expand_from_the_process_env() {
        let var = "ALPHACODE_TEST_MCP_EXPAND";
        crate::alphacode_core::env::set_var(var, "s3cret");
        assert_eq!(
            expand_env_value("s", "K", &format!("pre-${{{var}}}-post")).unwrap(),
            "pre-s3cret-post"
        );
        crate::alphacode_core::env::remove_var(var);
    }

    #[test]
    fn undefined_reference_is_a_named_error() {
        let error = expand_env_value("mysrv", "TOKEN", "${ALPHACODE_TEST_MCP_MISSING_9X}")
            .expect_err("undefined variable must error");
        let text = error.to_string();
        assert!(text.contains("ALPHACODE_TEST_MCP_MISSING_9X"), "{text}");
        assert!(text.contains("mysrv"), "{text}");
        assert!(text.contains("not set"), "{text}");
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::McpClient;
    use crate::mcp::protocol::McpServerConfig;

    /// A minimal fake stdio MCP server (shell script) that reports its own
    /// process cwd as the serverInfo name.
    fn fake_server_config() -> McpServerConfig {
        let script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*)
      printf '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","capabilities":{},"serverInfo":{"name":"%s","version":"0"}}}\n' "$PWD"
      ;;
    *'"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":2,"result":{"tools":[]}}\n'
      ;;
  esac
done
"#;
        McpServerConfig {
            project_source: None,
            command: "/bin/sh".to_string(),
            args: vec!["-c".to_string(), script.to_string()],
            env: Default::default(),
            headers: Default::default(),
            shared: false,
            transport: None,
            url: None,
            enabled: None,
            disabled: None,
            allowed_tools: None,
        }
    }

    #[tokio::test]
    async fn connect_in_dir_sets_subprocess_cwd() {
        // Issue #557: owned MCP servers must run in the session project dir.
        let dir = tempfile::tempdir().expect("tempdir");
        let expected = dir.path().canonicalize().expect("canonicalize");

        let client = McpClient::connect_in_dir(
            "cwd-test".to_string(),
            &fake_server_config(),
            Some(dir.path()),
        )
        .await
        .expect("connect");

        let reported = client.server_info().expect("server info").name;
        assert_eq!(
            std::path::Path::new(&reported)
                .canonicalize()
                .expect("canonicalize reported"),
            expected
        );
    }

    #[tokio::test]
    async fn connect_in_dir_missing_dir_falls_back_to_inherited_cwd() {
        let client = McpClient::connect_in_dir(
            "cwd-fallback-test".to_string(),
            &fake_server_config(),
            Some(std::path::Path::new("/nonexistent/alphacode-557")),
        )
        .await
        .expect("connect should fall back to inherited cwd");

        let reported = client.server_info().expect("server info").name;
        assert!(!reported.is_empty());
    }
}

#[cfg(test)]
mod http_tests {
    use super::McpClient;
    use crate::mcp::protocol::McpServerConfig;
    use serde_json::{Value, json};
    use std::collections::HashMap;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn streamable_http_initializes_reuses_session_and_lists_tools() {
        let auth_var = "ALPHACODE_TEST_MCP_HTTP_AUTH";
        crate::alphacode_core::env::set_var(auth_var, "fixture-token");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            for request_index in 0..4 {
                let (stream, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(stream);
                let mut request_line = String::new();
                reader.read_line(&mut request_line).await.unwrap();
                let mut content_length = 0usize;
                let mut session_header = None;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).await.unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    if let Some(value) = lower.strip_prefix("content-length:") {
                        content_length = value.trim().parse().unwrap();
                    }
                    if lower.starts_with("mcp-session-id:") {
                        session_header = Some(line.split_once(':').unwrap().1.trim().to_string());
                    }
                    if lower.starts_with("authorization:") {
                        assert_eq!(
                            line.split_once(':').unwrap().1.trim(),
                            "Bearer fixture-token"
                        );
                    }
                }
                if request_index == 3 {
                    assert!(request_line.starts_with("DELETE "));
                    assert_eq!(session_header.as_deref(), Some("fixture-session"));
                    reader
                        .get_mut()
                        .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await
                        .unwrap();
                    continue;
                }
                let mut body = vec![0; content_length];
                reader.read_exact(&mut body).await.unwrap();
                let request: Value = serde_json::from_slice(&body).unwrap();
                if request_index == 0 {
                    assert_eq!(request["method"], "initialize");
                    assert_eq!(request["params"]["clientInfo"]["name"], "alphacode");
                    let response = json!({
                        "jsonrpc": "2.0", "id": request["id"],
                        "result": {"protocolVersion":"2024-11-05", "capabilities":{"tools":{}},
                            "serverInfo":{"name":"fixture","version":"1"}}
                    })
                    .to_string();
                    let socket = reader.get_mut();
                    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: fixture-session\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", response.len(), response).as_bytes()).await.unwrap();
                } else if request_index == 1 {
                    assert_eq!(request["method"], "notifications/initialized");
                    assert_eq!(session_header.as_deref(), Some("fixture-session"));
                    reader.get_mut().write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                } else {
                    assert_eq!(request["method"], "tools/list");
                    assert_eq!(session_header.as_deref(), Some("fixture-session"));
                    let response = json!({"jsonrpc":"2.0", "id":request["id"], "result":{"tools":[{"name":"ping", "description":"test", "inputSchema":{"type":"object"}}]}}).to_string();
                    let socket = reader.into_inner();
                    let mut socket = socket;
                    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nMcp-Session-Id: fixture-session\r\nConnection: keep-alive\r\n\r\ndata: {response}\n\n").as_bytes()).await.unwrap();
                    socket.flush().await.unwrap();
                    tokio::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                        drop(socket);
                    });
                }
            }
        });
        let config = McpServerConfig {
            project_source: None,
            command: String::new(),
            args: vec![],
            env: HashMap::new(),
            headers: HashMap::from([(
                "Authorization".to_string(),
                format!("Bearer ${{{auth_var}}}"),
            )]),
            shared: true,
            transport: Some("http".to_string()),
            url: Some(endpoint),
            enabled: None,
            disabled: None,
            allowed_tools: None,
        };
        let client = McpClient::connect("fixture".to_string(), &config)
            .await
            .unwrap();
        assert_eq!(
            client
                .tools()
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            ["ping"]
        );
        let mut client = client;
        client.shutdown().await;
        server.await.unwrap();
        crate::alphacode_core::env::remove_var(auth_var);
    }
}
