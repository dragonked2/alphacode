//! Process-level MCP server status store.
//!
//! Connect outcomes used to evaporate: `connect_all` returned failures to a
//! caller that logged them, and a server that failed to start simply never
//! appeared anywhere a user could see. This store is the one record every
//! surface reads instead — the GUI capabilities payload, the CLI, and doctor
//! all derive their per-server state from it.
//!
//! It also keeps the last stderr line and the first non-JSON stdout line per
//! server, captured by the client's reader tasks. Those two lines are the
//! most useful debugging facts when a server will not start, and they used
//! to exist only inside log files.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Lifecycle state of one configured MCP server, as shown to users.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpServerState {
    /// Connected and its tools are available.
    Connected,
    /// Configured and enabled, but not connected yet (or no attempt has
    /// been recorded in this process).
    Connecting,
    /// The last connection attempt failed; `last_error` says why.
    Failed,
    /// Disabled in config; never spawned until re-enabled.
    Disabled,
    /// Defined by a project-local config file. Project servers are listed
    /// but never executed (the trust boundary in `protocol.rs`).
    BlockedProject,
}

impl McpServerState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Connected => "connected",
            Self::Connecting => "connecting",
            Self::Failed => "failed",
            Self::Disabled => "disabled",
            Self::BlockedProject => "blocked_project",
        }
    }
}

/// One server's recorded status.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerStatus {
    pub name: String,
    pub state: McpServerState,
    pub tool_count: usize,
    pub last_error: Option<String>,
    /// Milliseconds since the Unix epoch of the last recorded outcome.
    pub updated_at_ms: u64,
}

/// Debugging lines captured from a server's stdio streams.
#[derive(Debug, Clone, Default)]
pub struct McpServerDiagnostics {
    /// Last non-empty line the server wrote to stderr.
    pub last_stderr_line: Option<String>,
    /// First non-empty stdout line that was not a JSON-RPC message.
    pub first_non_json_line: Option<String>,
}

#[derive(Default)]
struct Store {
    statuses: HashMap<String, McpServerStatus>,
    diagnostics: HashMap<String, McpServerDiagnostics>,
}

fn store() -> &'static RwLock<Store> {
    static STORE: OnceLock<RwLock<Store>> = OnceLock::new();
    STORE.get_or_init(|| RwLock::new(Store::default()))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Record the latest known state of a server. Later records replace earlier
/// ones; `last_error` is kept only for the states that carry one.
pub fn record_status(
    name: &str,
    state: McpServerState,
    tool_count: usize,
    last_error: Option<String>,
) {
    let mut store = store().write().unwrap_or_else(|e| e.into_inner());
    store.statuses.insert(
        name.to_string(),
        McpServerStatus {
            name: name.to_string(),
            state,
            tool_count,
            last_error,
            updated_at_ms: now_ms(),
        },
    );
}

/// Drop a server's recorded status (it disconnected or was removed), so a
/// stale "connected" can never outlive the connection.
pub fn clear_status(name: &str) {
    let mut store = store().write().unwrap_or_else(|e| e.into_inner());
    store.statuses.remove(name);
}

/// All recorded statuses, sorted by server name.
pub fn server_statuses() -> Vec<McpServerStatus> {
    let store = store().read().unwrap_or_else(|e| e.into_inner());
    let mut statuses: Vec<McpServerStatus> = store.statuses.values().cloned().collect();
    statuses.sort_by(|a, b| a.name.cmp(&b.name));
    statuses
}

/// One server's recorded status, if any attempt has been recorded.
pub fn status_for(name: &str) -> Option<McpServerStatus> {
    let store = store().read().unwrap_or_else(|e| e.into_inner());
    store.statuses.get(name).cloned()
}

/// Note a stderr line from a server (called by the client's stderr reader).
pub fn note_stderr_line(name: &str, line: &str) {
    let mut store = store().write().unwrap_or_else(|e| e.into_inner());
    store
        .diagnostics
        .entry(name.to_string())
        .or_default()
        .last_stderr_line = Some(line.to_string());
}

/// Note a non-JSON stdout line from a server (called by the client's reader).
/// Only the first one is kept: it is the one that broke the protocol.
pub fn note_non_json_line(name: &str, line: &str) {
    let mut store = store().write().unwrap_or_else(|e| e.into_inner());
    let diag = store.diagnostics.entry(name.to_string()).or_default();
    if diag.first_non_json_line.is_none() {
        diag.first_non_json_line = Some(line.to_string());
    }
}

/// The captured diagnostics for a server.
pub fn diagnostics_for(name: &str) -> McpServerDiagnostics {
    let store = store().read().unwrap_or_else(|e| e.into_inner());
    store.diagnostics.get(name).cloned().unwrap_or_default()
}

/// Forget a server's diagnostics before a fresh connection attempt, so a
/// probe never classifies a new failure using a previous run's output.
pub fn clear_diagnostics(name: &str) {
    let mut store = store().write().unwrap_or_else(|e| e.into_inner());
    store.diagnostics.remove(name);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_replace_and_sort() {
        record_status("zeta", McpServerState::Failed, 0, Some("boom".into()));
        record_status("alpha", McpServerState::Connected, 3, None);
        record_status("zeta", McpServerState::Connected, 5, None);

        let all = server_statuses();
        let names: Vec<&str> = all
            .iter()
            .filter(|s| s.name == "alpha" || s.name == "zeta")
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(names, vec!["alpha", "zeta"]);
        let zeta = status_for("zeta").expect("zeta recorded");
        assert_eq!(zeta.state, McpServerState::Connected);
        assert_eq!(zeta.tool_count, 5);
        assert!(zeta.last_error.is_none(), "success clears the error");

        clear_status("zeta");
        assert!(status_for("zeta").is_none());
    }

    #[test]
    fn diagnostics_keep_last_stderr_and_first_non_json() {
        let name = "diag-test-server";
        clear_diagnostics(name);
        note_stderr_line(name, "first");
        note_stderr_line(name, "second");
        note_non_json_line(name, "banner v1");
        note_non_json_line(name, "banner v2");
        let diag = diagnostics_for(name);
        assert_eq!(diag.last_stderr_line.as_deref(), Some("second"));
        assert_eq!(diag.first_non_json_line.as_deref(), Some("banner v1"));
        clear_diagnostics(name);
        assert!(diagnostics_for(name).last_stderr_line.is_none());
    }
}
