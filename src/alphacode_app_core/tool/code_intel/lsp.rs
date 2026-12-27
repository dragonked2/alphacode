//! Minimal Language Server Protocol client: cached server processes,
//! JSON-RPC over stdio, bounded waits, graceful absence.
//!
//! One server per (project root, server command) is kept alive for the
//! process lifetime so post-edit diagnostics and `code_nav` queries do
//! not pay server startup (rust-analyzer indexing alone can take
//! seconds) on every call. Servers are only spawned when the binary is
//! already on PATH — never installed, never required; absence is a
//! normal outcome the caller falls back from.
//!
//! Concurrency model: each client is behind a mutex and requests are
//! sequential. A reader thread owns stdout, routes responses to the
//! waiting request by id, and records `publishDiagnostics`
//! notifications into a per-URI map the diagnostics path polls briefly
//! after `didOpen`/`didChange`. Server-initiated requests
//! (configuration, capability registration, work-done progress) are
//! answered with empty results so servers do not stall waiting on us.
//!
//! Every wait is bounded by the caller's deadline; a wedged server is
//! killed and evicted so the next call respawns cleanly instead of
//! inheriting the wedge.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use super::Diagnostic;

/// A language server we know how to drive, by file extension.
pub(crate) struct ServerSpec {
    pub command: &'static str,
    pub args: &'static [&'static str],
    pub language_id: &'static str,
}

pub(crate) fn server_for_extension(ext: &str) -> Option<ServerSpec> {
    match ext {
        "rs" => Some(ServerSpec {
            command: "rust-analyzer",
            args: &[],
            language_id: "rust",
        }),
        "ts" | "tsx" | "mts" | "cts" => Some(ServerSpec {
            command: "typescript-language-server",
            args: &["--stdio"],
            language_id: "typescript",
        }),
        "js" | "jsx" | "mjs" | "cjs" => Some(ServerSpec {
            command: "typescript-language-server",
            args: &["--stdio"],
            language_id: "javascript",
        }),
        "py" | "pyi" => Some(ServerSpec {
            command: "pyright-langserver",
            args: &["--stdio"],
            language_id: "python",
        }),
        "go" => Some(ServerSpec {
            command: "gopls",
            args: &["serve"],
            language_id: "go",
        }),
        "c" | "h" | "cpp" | "cc" | "cxx" | "hpp" => Some(ServerSpec {
            command: "clangd",
            args: &["--background-index=false"],
            language_id: "cpp",
        }),
        _ => None,
    }
}

/// Is `command` resolvable on PATH (or an existing path)? Cached: PATH
/// does not change under a running agent in any way worth re-scanning
/// per edit.
pub(crate) fn command_available(command: &str) -> bool {
    static CACHE: LazyLock<Mutex<HashMap<String, bool>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    if let Ok(cache) = CACHE.lock()
        && let Some(found) = cache.get(command)
    {
        return *found;
    }
    let found = resolve_on_path(command).is_some();
    if let Ok(mut cache) = CACHE.lock() {
        cache.insert(command.to_string(), found);
    }
    found
}

/// A PATH candidate counts only when it can actually be executed: on
/// Unix a same-named non-executable file (a stray download, a README
/// named like the tool) must not shadow the real binary later on PATH
/// or report the tool present when spawning it would fail.
fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|meta| meta.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub(crate) fn resolve_on_path(command: &str) -> Option<PathBuf> {
    let path = Path::new(command);
    if path.components().count() > 1 {
        return is_executable_file(path).then(|| path.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    let extensions: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT".to_string())
            .split(';')
            .map(|ext| ext.trim().to_ascii_lowercase())
            .filter(|ext| !ext.is_empty())
            .collect()
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&path_var) {
        for ext in &extensions {
            let candidate = dir.join(format!("{command}{ext}"));
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

type PendingMap = Arc<Mutex<HashMap<i64, Sender<Value>>>>;
type DiagnosticsMap = Arc<Mutex<HashMap<String, Vec<Diagnostic>>>>;

struct LspClient {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    next_id: i64,
    pending: PendingMap,
    diagnostics: DiagnosticsMap,
    /// URIs already opened with this server (didOpen once, then
    /// didChange with a bumped version).
    open_versions: HashMap<String, i64>,
}

type ClientMap = HashMap<(PathBuf, String), Arc<Mutex<LspClient>>>;

static CLIENTS: LazyLock<Mutex<ClientMap>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Get (spawning + initializing if needed) the cached client for this
/// root/server. `None` when the binary is absent or initialization
/// fails within `deadline` — callers fall back silently.
fn client_for(root: &Path, spec: &ServerSpec, deadline: Instant) -> Option<Arc<Mutex<LspClient>>> {
    if !command_available(spec.command) {
        return None;
    }
    let key = (root.to_path_buf(), spec.command.to_string());
    {
        let clients = CLIENTS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(client) = clients.get(&key) {
            return Some(Arc::clone(client));
        }
    }
    let client = spawn_client(root, spec, deadline)?;
    let client = Arc::new(Mutex::new(client));
    let mut clients = CLIENTS.lock().unwrap_or_else(|e| e.into_inner());
    // Another thread may have won the race; keep theirs (already warm).
    Some(Arc::clone(clients.entry(key).or_insert(client)))
}

fn evict(root: &Path, command: &str) {
    let mut clients = CLIENTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(client) = clients.remove(&(root.to_path_buf(), command.to_string()))
        && let Ok(mut client) = client.lock()
    {
        let _ = client.child.kill();
        let _ = client.child.wait();
    }
}

fn spawn_client(root: &Path, spec: &ServerSpec, deadline: Instant) -> Option<LspClient> {
    // Spawn the resolved path, not the bare name: on Windows a bare
    // `typescript-language-server`/`pyright-langserver` never resolves
    // to the npm `.cmd` shim (CreateProcess only appends `.exe`), so
    // the availability check passed and every spawn silently failed.
    let program = resolve_on_path(spec.command)?;
    let mut command = crate::alphacode_base::platform::helper_command(&program);
    command
        .args(spec.args)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn().ok()?;
    let stdin = Arc::new(Mutex::new(child.stdin.take()?));
    let stdout = child.stdout.take()?;
    let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
    let diagnostics: DiagnosticsMap = Arc::new(Mutex::new(HashMap::new()));
    spawn_reader(
        stdout,
        Arc::clone(&pending),
        Arc::clone(&diagnostics),
        Arc::clone(&stdin),
    );
    let mut client = LspClient {
        child,
        stdin,
        next_id: 0,
        pending,
        diagnostics,
        open_versions: HashMap::new(),
    };
    let root_uri = path_to_uri(root);
    let result = client.request(
        "initialize",
        json!({
            "processId": std::process::id(),
            "rootUri": root_uri,
            "capabilities": {
                "textDocument": {
                    "publishDiagnostics": { "relatedInformation": false },
                    "definition": { "linkSupport": true },
                    "references": {},
                    "hover": { "contentFormat": ["plaintext", "markdown"] },
                    "documentSymbol": { "hierarchicalDocumentSymbolSupport": true }
                },
                "workspace": { "configuration": true }
            },
            "workspaceFolders": [{ "uri": root_uri, "name": "workspace" }]
        }),
        deadline,
    );
    if result.is_none() {
        let _ = client.child.kill();
        let _ = client.child.wait();
        return None;
    }
    client.notify("initialized", json!({}));
    Some(client)
}

fn spawn_reader(
    stdout: std::process::ChildStdout,
    pending: PendingMap,
    diagnostics: DiagnosticsMap,
    stdin: Arc<Mutex<ChildStdin>>,
) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let Some(message) = read_message(&mut reader) else {
                break;
            };
            if let Some(id) = message.get("id").and_then(Value::as_i64)
                && (message.get("result").is_some() || message.get("error").is_some())
            {
                let sender = pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                if let Some(sender) = sender {
                    let _ = sender.send(message);
                }
                continue;
            }
            if message.get("method").and_then(Value::as_str)
                == Some("textDocument/publishDiagnostics")
                && let Some(params) = message.get("params")
                && let Some(uri) = params.get("uri").and_then(Value::as_str)
            {
                let parsed = params
                    .get("diagnostics")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|item| parse_lsp_diagnostic(uri, item))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                diagnostics
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(uri.to_string(), parsed);
            }
            // Server-initiated requests (workspace/configuration,
            // client/registerCapability, window/workDoneProgress/create)
            // must be answered or some servers stall initialization.
            // Empty/null results are the correct "no opinion" reply.
            if let Some(id) = message.get("id").cloned()
                && message.get("method").is_some()
            {
                let result = if message.get("method").and_then(Value::as_str)
                    == Some("workspace/configuration")
                {
                    let count = message
                        .get("params")
                        .and_then(|params| params.get("items"))
                        .and_then(Value::as_array)
                        .map_or(0, Vec::len);
                    Value::Array(vec![Value::Null; count])
                } else {
                    Value::Null
                };
                let reply = json!({ "jsonrpc": "2.0", "id": id, "result": result });
                let body = reply.to_string();
                if let Ok(mut writer) = stdin.lock() {
                    let _ = write!(writer, "Content-Length: {}\r\n\r\n{}", body.len(), body);
                    let _ = writer.flush();
                }
            }
        }
        // Server exited: fail every waiter instead of hanging them.
        let waiters: Vec<Sender<Value>> = pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, sender)| sender)
            .collect();
        drop(waiters);
    });
}

fn read_message(reader: &mut BufReader<std::process::ChildStdout>) -> Option<Value> {
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("Content-Length")
        {
            content_length = value.trim().parse().ok();
        }
    }
    let length = content_length?;
    if length > 64 * 1024 * 1024 {
        return None;
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

impl LspClient {
    fn send(&mut self, message: &Value) -> bool {
        let body = message.to_string();
        let Ok(mut writer) = self.stdin.lock() else {
            return false;
        };
        write!(writer, "Content-Length: {}\r\n\r\n{}", body.len(), body).is_ok()
            && writer.flush().is_ok()
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    fn request(&mut self, method: &str, params: Value, deadline: Instant) -> Option<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let (sender, receiver): (Sender<Value>, Receiver<Value>) = channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, sender);
        if !self.send(&json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params
        })) {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            return None;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        match receiver.recv_timeout(remaining) {
            Ok(message) => message.get("result").cloned(),
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                None
            }
        }
    }

    /// didOpen on first sight, didChange (full text) afterwards.
    fn sync_document(&mut self, path: &Path, language_id: &str) -> Option<String> {
        let uri = path_to_uri(path);
        let text = std::fs::read_to_string(path).ok()?;
        if let Some(version) = self.open_versions.get_mut(&uri) {
            *version += 1;
            let version = *version;
            self.notify(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": uri, "version": version },
                    "contentChanges": [{ "text": text }]
                }),
            );
        } else {
            self.open_versions.insert(uri.clone(), 1);
            self.notify(
                "textDocument/didOpen",
                json!({
                    "textDocument": {
                        "uri": uri, "languageId": language_id, "version": 1, "text": text
                    }
                }),
            );
        }
        Some(uri)
    }
}

pub(crate) fn path_to_uri(path: &Path) -> String {
    // file:// URI with percent-encoding for the characters that would
    // break parsing; enough for local paths on all platforms.
    let raw = path.to_string_lossy().replace('\\', "/");
    let mut uri = String::from("file://");
    if !raw.starts_with('/') {
        uri.push('/');
    }
    for ch in raw.chars() {
        match ch {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '/' | ':' | '.' | '-' | '_' | '~' => uri.push(ch),
            _ => {
                let mut buf = [0u8; 4];
                for byte in ch.encode_utf8(&mut buf).bytes() {
                    uri.push_str(&format!("%{byte:02X}"));
                }
            }
        }
    }
    uri
}

pub(crate) fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let mut bytes: Vec<u8> = Vec::with_capacity(rest.len());
    let raw = rest.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%'
            && i + 2 < raw.len()
            && let Ok(byte) = u8::from_str_radix(&rest[i + 1..i + 3], 16)
        {
            bytes.push(byte);
            i += 3;
        } else {
            bytes.push(raw[i]);
            i += 1;
        }
    }
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    // file:///C:/... -> C:/... on Windows.
    if text.len() > 2 && text.starts_with('/') && text.as_bytes()[2] == b':' {
        text.remove(0);
    }
    Some(PathBuf::from(text))
}

fn parse_lsp_diagnostic(uri: &str, item: &Value) -> Option<Diagnostic> {
    let range = item.get("range")?;
    let start = range.get("start")?;
    let severity = match item.get("severity").and_then(Value::as_u64).unwrap_or(1) {
        1 => "error",
        2 => "warning",
        3 => "info",
        _ => "hint",
    };
    Some(Diagnostic {
        path: uri_to_path(uri)?,
        line: start.get("line").and_then(Value::as_u64).unwrap_or(0) as usize + 1,
        column: start.get("character").and_then(Value::as_u64).unwrap_or(0) as usize + 1,
        severity: severity.to_string(),
        message: item
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .lines()
            .next()
            .unwrap_or("")
            .to_string(),
        source: item
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("lsp")
            .to_string(),
    })
}

/// Diagnostics for `paths` via their language servers. Returns `None`
/// when no server covers any path (caller falls back to compilers);
/// `Some` (possibly empty = clean) when at least one server answered.
pub(crate) fn lsp_diagnostics(
    root: &Path,
    paths: &[PathBuf],
    budget: Duration,
) -> Option<Vec<Diagnostic>> {
    let deadline = Instant::now() + budget;
    let mut covered = false;
    let mut out: Vec<Diagnostic> = Vec::new();
    // Group by server command so each client syncs once.
    let mut by_command: HashMap<&'static str, Vec<(&PathBuf, ServerSpec)>> = HashMap::new();
    for path in paths {
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if let Some(spec) = server_for_extension(&ext.to_ascii_lowercase()) {
            by_command
                .entry(spec.command)
                .or_default()
                .push((path, spec));
        }
    }
    for (_command, group) in by_command {
        let spec = &group[0].1;
        let Some(client) = client_for(root, spec, deadline) else {
            continue;
        };
        let mut uris: Vec<String> = Vec::new();
        {
            let mut guard = client.lock().unwrap_or_else(|e| e.into_inner());
            for (path, spec) in &group {
                if let Some(uri) = guard.sync_document(path, spec.language_id) {
                    uris.push(uri);
                }
            }
        }
        if uris.is_empty() {
            continue;
        }
        covered = true;
        // Servers publish asynchronously; poll briefly for fresh
        // diagnostics. A short settle window keeps the edit loop fast
        // while still catching the common case (warm server answers in
        // tens of ms). First-ever sync may miss; the next edit catches.
        let settle = Instant::now() + Duration::from_millis(600).min(budget / 2);
        loop {
            let ready = {
                let guard = client.lock().unwrap_or_else(|e| e.into_inner());
                let map = guard.diagnostics.lock().unwrap_or_else(|e| e.into_inner());
                uris.iter().all(|uri| map.contains_key(uri))
            };
            if ready || Instant::now() >= settle || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let guard = client.lock().unwrap_or_else(|e| e.into_inner());
        let map = guard.diagnostics.lock().unwrap_or_else(|e| e.into_inner());
        for uri in &uris {
            if let Some(diagnostics) = map.get(uri) {
                out.extend(diagnostics.iter().cloned());
            }
        }
        drop(map);
        drop(guard);
    }
    covered.then_some(out)
}

/// One LSP navigation request. `method` is the full LSP method name;
/// `params` are built by the caller. `None` = no server / no answer.
pub(crate) fn lsp_request(
    root: &Path,
    file: &Path,
    method: &str,
    params: Value,
    budget: Duration,
) -> Option<Value> {
    let ext = file.extension()?.to_str()?.to_ascii_lowercase();
    let spec = server_for_extension(&ext)?;
    let deadline = Instant::now() + budget;
    let client = client_for(root, &spec, deadline)?;
    let mut guard = client.lock().unwrap_or_else(|e| e.into_inner());
    guard.sync_document(file, spec.language_id)?;
    let result = guard.request(method, params, deadline);
    if result.is_none() && Instant::now() >= deadline {
        // Wedged server: evict so the next call respawns.
        drop(guard);
        evict(root, spec.command);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_round_trip() {
        let path = PathBuf::from("/tmp/some dir/file#1.rs");
        let uri = path_to_uri(&path);
        assert_eq!(uri, "file:///tmp/some%20dir/file%231.rs");
        assert_eq!(uri_to_path(&uri), Some(path));
    }

    #[test]
    fn parse_diagnostic_maps_severity_and_position() {
        let item = json!({
            "range": { "start": { "line": 4, "character": 2 }, "end": { "line": 4, "character": 9 } },
            "severity": 1,
            "source": "rust-analyzer",
            "message": "cannot find value `x` in this scope\nsecond line"
        });
        let diag = parse_lsp_diagnostic("file:///proj/src/main.rs", &item).expect("parsed");
        assert_eq!(diag.line, 5);
        assert_eq!(diag.column, 3);
        assert_eq!(diag.severity, "error");
        assert_eq!(diag.message, "cannot find value `x` in this scope");
    }

    #[test]
    fn unknown_extension_has_no_server() {
        assert!(server_for_extension("txt").is_none());
        assert!(server_for_extension("rs").is_some());
    }
}
