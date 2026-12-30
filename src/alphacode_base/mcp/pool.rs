//! Shared MCP Server Pool
//!
//! Manages a global pool of MCP server processes that are shared across
//! all alphacode sessions. Instead of each session spawning its own set of
//! MCP servers (N sessions × M servers = N×M processes), sessions share
//! a single pool (M processes total).
//!
//! Sessions get lightweight `McpHandle` clones that can send concurrent
//! requests to shared server processes. Request/response correlation by
//! ID ensures no interference between sessions.

use super::client::{McpClient, McpHandle};
use super::protocol::{McpConfig, McpServerConfig, McpToolDef};
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, Notify, RwLock};

const FAILED_CONNECT_RETRY_COOLDOWN: Duration = Duration::from_secs(30);
/// Upper bound a waiter spends on another task's connect attempt. Leader
/// connect is itself bounded (initialize + tools/list timeouts), so this
/// only fires when the leader is wedged or was cancelled without cleanup.
const CONNECT_WAIT_TIMEOUT: Duration = Duration::from_secs(75);

/// In-flight connect registry shared by the pool and the per-session
/// manager. A std mutex (not tokio) so the RAII guard can clean up in
/// `Drop`, which is the whole point: a cancelled/timed-out leader must not
/// leak its entry and hang every later waiter for the daemon's lifetime.
pub(crate) type ConnectingMap = std::sync::Mutex<HashMap<String, Arc<Notify>>>;

pub(crate) struct ConnectGuard {
    map: Arc<ConnectingMap>,
    name: String,
    notify: Arc<Notify>,
    armed: bool,
}

impl ConnectGuard {
    pub(crate) fn new(map: Arc<ConnectingMap>, name: String, notify: Arc<Notify>) -> Self {
        Self {
            map,
            name,
            notify,
            armed: true,
        }
    }
    /// Normal completion already removed/notified the entry.
    pub(crate) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ConnectGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(mut connecting) = self.map.lock()
            && connecting
                .get(&self.name)
                .is_some_and(|current| Arc::ptr_eq(current, &self.notify))
        {
            connecting.remove(&self.name);
        }
        // Wake waiters either way: they re-check state and either become
        // the new leader (bounded) or fail with an error, never hang.
        self.notify.notify_waiters();
    }
}

/// Remove a connecting entry (disconnect fencing) and wake its waiters.
pub(crate) fn cancel_connecting(map: &ConnectingMap, name: &str) {
    let notify = map.lock().unwrap_or_else(|e| e.into_inner()).remove(name);
    if let Some(notify) = notify {
        notify.notify_waiters();
    }
}

#[derive(Clone)]
struct FailedConnectRecord {
    message: String,
    failed_at: Instant,
}

enum ConnectAttempt {
    Connected,
    Leader(Arc<Notify>),
    Wait(Arc<Notify>),
}

/// Global shared pool of MCP server processes.
///
/// Only one pool exists per alphacode daemon. It owns the child processes
/// and hands out cheap `McpHandle` clones to sessions.
pub struct SharedMcpPool {
    clients: Mutex<HashMap<String, McpClient>>,
    handles: RwLock<HashMap<String, McpHandle>>,
    config: RwLock<McpConfig>,
    ref_counts: Mutex<HashMap<String, usize>>,
    connecting: Arc<ConnectingMap>,
    last_errors: RwLock<HashMap<String, FailedConnectRecord>>,
    /// Per-server generation, bumped by disconnect/reload/eviction fencing.
    /// A connect leader that started before a disconnect must not resurrect
    /// the server when it finishes.
    epochs: std::sync::Mutex<HashMap<String, u64>>,
    /// Last config used per server, so a dead handle can be reconnected on
    /// the next call even for ad-hoc `connect_server` servers.
    configs: RwLock<HashMap<String, McpServerConfig>>,
}

impl SharedMcpPool {
    /// Create a new shared pool with the given config
    pub fn new(config: McpConfig) -> Self {
        Self {
            clients: Mutex::new(HashMap::new()),
            handles: RwLock::new(HashMap::new()),
            config: RwLock::new(config),
            ref_counts: Mutex::new(HashMap::new()),
            connecting: Arc::new(std::sync::Mutex::new(HashMap::new())),
            last_errors: RwLock::new(HashMap::new()),
            epochs: std::sync::Mutex::new(HashMap::new()),
            configs: RwLock::new(HashMap::new()),
        }
    }

    fn epoch(&self, name: &str) -> u64 {
        self.epochs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .copied()
            .unwrap_or(0)
    }

    fn bump_epoch(&self, name: &str) {
        let mut epochs = self.epochs.lock().unwrap_or_else(|e| e.into_inner());
        *epochs.entry(name.to_string()).or_insert(0) += 1;
    }

    /// Create pool loading config from default locations
    pub fn from_default_config() -> Self {
        Self::new(McpConfig::load())
    }

    /// Connect to all configured servers.
    /// Returns (successes, failures).
    pub async fn connect_all(&self) -> (usize, Vec<(String, String)>) {
        let config = self.config.read().await;
        let mut connect_futures = Vec::new();

        for (name, server_config) in &config.servers {
            // Disabled servers stay configured but are never auto-spawned
            // (issue #436); they can still be connected on demand by name.
            if !server_config.can_auto_connect() {
                continue;
            }
            // Non-shared servers are owned per-session (with the session cwd)
            // and must never be spawned in the daemon-global pool (issue #557).
            if !server_config.shared {
                continue;
            }
            let name = name.clone();
            let server_config = server_config.clone();
            connect_futures.push(async move {
                let result = self.ensure_connected(name.clone(), server_config).await;
                (name, result)
            });
        }
        drop(config);

        let mut successes = 0;
        let mut failures = Vec::new();

        for (name, result) in futures::future::join_all(connect_futures).await {
            match result {
                Ok(new_connection) => {
                    if new_connection {
                        successes += 1;
                    }
                }
                Err(error_msg) => {
                    crate::logging::warn_once_signature(
                        &format!("mcp-connect-failed:{name}:{error_msg}"),
                        || {
                            format!(
                                "Failed to connect to MCP server '{name}': {error_msg}                                  (check the server command in ~/.alphacode/mcp.json;                                  run `alphacode doctor` for stale paths)"
                            )
                        },
                    );
                    failures.push((name, error_msg));
                }
            }
        }

        if successes == 0 {
            successes = self.handles.read().await.len();
        }

        (successes, failures)
    }

    /// Connect to a specific server by name and config
    pub async fn connect_server(&self, name: &str, config: &McpServerConfig) -> Result<()> {
        self.ensure_connected(name.to_string(), config.clone())
            .await
            .map(|_| ())
            .map_err(|error_msg| anyhow::anyhow!(error_msg))
            .with_context(|| format!("Failed to connect to MCP server '{}'", name))
    }

    /// Disconnect a specific server. Fences any in-flight connect: the
    /// leader's result is discarded on finish and waiters wake with an
    /// error instead of resurrecting the server.
    pub async fn disconnect_server(&self, name: &str) {
        self.bump_epoch(name);
        cancel_connecting(&self.connecting, name);
        super::status::clear_status(name);
        {
            let mut handles = self.handles.write().await;
            handles.remove(name);
        }
        {
            let mut clients = self.clients.lock().await;
            if let Some(mut client) = clients.remove(name) {
                client.shutdown().await;
            }
        }
        {
            let mut refs = self.ref_counts.lock().await;
            refs.remove(name);
        }
        {
            let mut errors = self.last_errors.write().await;
            errors.remove(name);
        }
        {
            let mut configs = self.configs.write().await;
            configs.remove(name);
        }
    }

    /// Disconnect all servers, fencing in-flight connects the same way.
    pub async fn disconnect_all(&self) {
        let names: Vec<String> = {
            let mut names: Vec<String> = self.handles.read().await.keys().cloned().collect();
            names.extend(self.configs.read().await.keys().cloned());
            names.extend(
                self.connecting
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .keys()
                    .cloned(),
            );
            names.sort();
            names.dedup();
            names
        };
        for name in &names {
            self.bump_epoch(name);
            cancel_connecting(&self.connecting, name);
            super::status::clear_status(name);
        }
        {
            let mut handles = self.handles.write().await;
            handles.clear();
        }
        {
            let mut clients = self.clients.lock().await;
            for (_, mut client) in clients.drain() {
                client.shutdown().await;
            }
        }
        {
            let mut refs = self.ref_counts.lock().await;
            refs.clear();
        }
        {
            let mut errors = self.last_errors.write().await;
            errors.clear();
        }
        {
            let mut configs = self.configs.write().await;
            configs.clear();
        }
    }

    /// Evict `name` iff its current handle is dead (and, when `expected` is
    /// given, is still that exact transport, so a replacement connected in
    /// the meantime is never removed). Returns true when evicted. The
    /// stored config is kept so the next call can reconnect.
    pub async fn evict_dead(&self, name: &str, expected: Option<&McpHandle>) -> bool {
        let dead = {
            let handles = self.handles.read().await;
            match handles.get(name) {
                Some(handle) => {
                    !handle.is_alive()
                        && expected.is_none_or(|expected| handle.same_transport(expected))
                }
                None => false,
            }
        };
        if !dead {
            return false;
        }
        crate::logging::warn(&format!(
            "MCP pool: evicting dead server '{name}'; it will reconnect on next use"
        ));
        {
            let mut handles = self.handles.write().await;
            // Re-check under the write lock: a fresh handle may have landed.
            match handles.get(name) {
                Some(handle) if !handle.is_alive() => {
                    handles.remove(name);
                }
                _ => return false,
            }
        }
        {
            let mut clients = self.clients.lock().await;
            if let Some(mut client) = clients.remove(name) {
                client.shutdown().await;
            }
        }
        {
            let mut errors = self.last_errors.write().await;
            errors.remove(name);
        }
        super::status::record_status(
            name,
            super::status::McpServerState::Failed,
            0,
            Some("server process/transport died; evicted for reconnect".to_string()),
        );
        true
    }

    /// Live handle for `name`, evicting it first if it died.
    async fn live_handle(&self, name: &str) -> Option<McpHandle> {
        let handle = self.handles.read().await.get(name).cloned()?;
        if handle.is_alive() {
            Some(handle)
        } else {
            self.evict_dead(name, Some(&handle)).await;
            None
        }
    }

    /// Get handles for all connected servers (for a new session).
    /// Increments reference counts.
    pub async fn acquire_handles(&self, session_id: &str) -> HashMap<String, McpHandle> {
        let (result, dead): (HashMap<String, McpHandle>, Vec<String>) = {
            let handles = self.handles.read().await;
            let mut alive = HashMap::new();
            let mut dead = Vec::new();
            for (name, handle) in handles.iter() {
                if handle.is_alive() {
                    alive.insert(name.clone(), handle.clone());
                } else {
                    dead.push(name.clone());
                }
            }
            (alive, dead)
        };
        for name in dead {
            self.evict_dead(&name, None).await;
        }

        let mut refs = self.ref_counts.lock().await;
        for name in result.keys() {
            *refs.entry(name.clone()).or_insert(0) += 1;
        }

        if !result.is_empty() {
            crate::logging::info(&format!(
                "MCP pool: session '{}' acquired {} server handle(s)",
                session_id,
                result.len()
            ));
        }

        result
    }

    /// Release handles when a session disconnects.
    /// Decrements reference counts.
    pub async fn release_handles(&self, session_id: &str, server_names: &[String]) {
        let mut refs = self.ref_counts.lock().await;
        for name in server_names {
            if let Some(count) = refs.get_mut(name) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    refs.remove(name);
                }
            }
        }

        if !server_names.is_empty() {
            crate::logging::info(&format!(
                "MCP pool: session '{}' released {} server handle(s)",
                session_id,
                server_names.len()
            ));
        }
    }

    /// Get a handle for a specific server
    pub async fn get_handle(&self, name: &str) -> Option<McpHandle> {
        self.live_handle(name).await
    }

    /// The `allowed_tools` list for a server, from the last config it was
    /// connected with, else the pool config. `None` = no allowlist.
    async fn allowed_tools_for(&self, server: &str) -> Option<Vec<String>> {
        if let Some(config) = self.configs.read().await.get(server) {
            return config.allowed_tools.clone();
        }
        self.config
            .read()
            .await
            .servers
            .get(server)
            .and_then(|config| config.allowed_tools.clone())
    }

    /// Get all available tools from all connected servers, after the trust
    /// filter (per-server `allowed_tools` + description-poisoning scan),
    /// matching `McpManager::all_tools`.
    pub async fn all_tools(&self) -> Vec<(String, McpToolDef)> {
        let by_server: Vec<(String, Vec<McpToolDef>)> = {
            let handles = self.handles.read().await;
            handles
                .iter()
                .filter(|(_, h)| h.is_alive())
                .map(|(server_name, handle)| (server_name.clone(), handle.tools()))
                .collect()
        };
        let mut tools = Vec::new();
        for (server_name, defs) in by_server {
            let allowed = self.allowed_tools_for(&server_name).await;
            for tool in super::trust::retain_trusted_tools(&server_name, defs, allowed.as_deref()) {
                tools.push((server_name.clone(), tool));
            }
        }
        tools
    }

    /// Get list of connected server names
    pub async fn connected_servers(&self) -> Vec<String> {
        let handles = self.handles.read().await;
        handles
            .iter()
            .filter(|(_, handle)| handle.is_alive())
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Call a tool on a specific server. A dead handle is evicted and the
    /// server reconnected (bounded by the connect path) before the call;
    /// a call that fails mid-flight is not retried (it may have executed),
    /// but its dead handle is evicted so the *next* call reconnects.
    pub async fn call_tool(
        &self,
        server: &str,
        tool: &str,
        arguments: serde_json::Value,
    ) -> Result<super::protocol::ToolCallResult> {
        // Least-privilege gate before any fast path (see manager call_tool).
        if let Some(allowed) = self.allowed_tools_for(server).await
            && !super::trust::tool_allowed(Some(&allowed), tool)
        {
            anyhow::bail!("MCP tool '{server}:{tool}' is not in the server's allowed_tools list");
        }
        if let Some(handle) = self.live_handle(server).await {
            let result = handle.call_tool(tool, arguments).await;
            if result.is_err() && !handle.is_alive() {
                self.evict_dead(server, Some(&handle)).await;
            }
            return result;
        }
        // Not connected (or just evicted as dead): reconnect from the last
        // known config, then call once.
        let config = self.configs.read().await.get(server).cloned();
        let config = match config {
            Some(config) => Some(config),
            None => self.config.read().await.servers.get(server).cloned(),
        };
        if let Some(config) = config {
            self.ensure_connected(server.to_string(), config)
                .await
                .map_err(|error| anyhow::anyhow!(error))?;
            if let Some(handle) = self.live_handle(server).await {
                return handle.call_tool(tool, arguments).await;
            }
        }
        anyhow::bail!("MCP server '{}' not connected", server)
    }

    /// Reload config, scoped per server: servers whose config is unchanged
    /// keep running (other sessions' handles stay valid); only removed or
    /// changed servers are disconnected, and new/changed ones connected.
    pub async fn reload(&self) -> (usize, Vec<(String, String)>) {
        let new_config = McpConfig::load();
        let old_config = self.config.read().await.clone();
        for (name, old) in &old_config.servers {
            match new_config.servers.get(name) {
                Some(new) if new == old && new.can_auto_connect() && new.shared => {}
                _ => self.disconnect_server(name).await,
            }
        }
        // Evict anything that died in the meantime so connect_all revives it.
        let names: Vec<String> = self.handles.read().await.keys().cloned().collect();
        for name in names {
            self.evict_dead(&name, None).await;
        }
        *self.config.write().await = new_config;
        self.connect_all().await
    }

    /// Get current config
    pub async fn config(&self) -> McpConfig {
        self.config.read().await.clone()
    }

    /// Check if any servers are connected
    pub async fn has_connections(&self) -> bool {
        let handles = self.handles.read().await;
        handles.values().any(|handle| handle.is_alive())
    }

    /// Get reference counts (for debugging)
    pub async fn ref_counts(&self) -> HashMap<String, usize> {
        self.ref_counts.lock().await.clone()
    }

    async fn begin_connect(&self, name: &str) -> ConnectAttempt {
        if self.live_handle(name).await.is_some() {
            return ConnectAttempt::Connected;
        }
        let notify = {
            let mut connecting = self.connecting.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(notify) = connecting.get(name) {
                return ConnectAttempt::Wait(Arc::clone(notify));
            }
            let notify = Arc::new(Notify::new());
            connecting.insert(name.to_string(), Arc::clone(&notify));
            notify
        };
        // A leader may have finished between the liveness check and taking
        // the connecting slot; do not spawn a duplicate.
        if self.live_handle(name).await.is_some() {
            cancel_connecting(&self.connecting, name);
            return ConnectAttempt::Connected;
        }
        ConnectAttempt::Leader(notify)
    }

    async fn finish_connect(
        &self,
        name: &str,
        notify: Arc<Notify>,
        epoch: u64,
        result: Result<McpClient>,
    ) {
        match result {
            Ok(mut client) if self.epoch(name) != epoch => {
                // Disconnected/reloaded while connecting: do not resurrect.
                crate::logging::info(&format!(
                    "MCP pool: discarding '{name}' connect that finished after disconnect"
                ));
                client.shutdown().await;
            }
            Ok(client) => {
                super::status::record_status(
                    name,
                    super::status::McpServerState::Connected,
                    client.tools().len(),
                    None,
                );
                let handle = client.handle();
                {
                    let mut handles = self.handles.write().await;
                    handles.insert(name.to_string(), handle);
                }
                {
                    let mut clients = self.clients.lock().await;
                    if let Some(mut replaced) = clients.insert(name.to_string(), client) {
                        replaced.shutdown().await;
                    }
                }
                {
                    let mut errors = self.last_errors.write().await;
                    errors.remove(name);
                }
            }
            Err(error) => {
                if self.epoch(name) == epoch {
                    let message = format!("{error:#}");
                    super::status::record_status(
                        name,
                        super::status::McpServerState::Failed,
                        0,
                        Some(message.clone()),
                    );
                    let mut errors = self.last_errors.write().await;
                    errors.insert(
                        name.to_string(),
                        FailedConnectRecord {
                            message,
                            failed_at: Instant::now(),
                        },
                    );
                }
            }
        }

        {
            let mut connecting = self.connecting.lock().unwrap_or_else(|e| e.into_inner());
            if connecting
                .get(name)
                .is_some_and(|current| Arc::ptr_eq(current, &notify))
            {
                connecting.remove(name);
            }
        }

        notify.notify_waiters();
    }

    async fn ensure_connected(
        &self,
        name: String,
        config: McpServerConfig,
    ) -> std::result::Result<bool, String> {
        config
            .ensure_connection_allowed()
            .map_err(|error| error.to_string())?;
        {
            let mut configs = self.configs.write().await;
            configs.insert(name.clone(), config.clone());
        }
        // Bounded loop: a waiter whose leader was cancelled (guard cleaned
        // the entry, no failure recorded) may become the next leader, but
        // never more than twice, and never after a disconnect fence.
        for attempt in 0..2 {
            if self.live_handle(&name).await.is_some() {
                return Ok(false);
            }
            if attempt == 0
                && let Some(record) = self.recent_failure(&name).await
            {
                let retry_after = FAILED_CONNECT_RETRY_COOLDOWN
                    .saturating_sub(record.failed_at.elapsed())
                    .as_secs()
                    .max(1);
                crate::logging::info(&format!(
                    "MCP: Skipping reconnect to '{name}' for {retry_after}s after recent failure"
                ));
                return Err(format!(
                    "{} (retry suppressed for ~{}s after recent failure)",
                    record.message, retry_after
                ));
            }
            let epoch = self.epoch(&name);
            match self.begin_connect(&name).await {
                ConnectAttempt::Connected => return Ok(false),
                ConnectAttempt::Wait(notify) => {
                    // Register interest before checking state so a notify
                    // racing us is not lost; bounded so waiters never hang.
                    let notified = notify.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    if self.live_handle(&name).await.is_some() {
                        return Ok(false);
                    }
                    match tokio::time::timeout(CONNECT_WAIT_TIMEOUT, notified).await {
                        Ok(()) => {}
                        Err(_) => {
                            return Err(format!(
                                "timed out after {}s waiting for MCP server '{name}' to connect",
                                CONNECT_WAIT_TIMEOUT.as_secs()
                            ));
                        }
                    }
                    if self.epoch(&name) != epoch {
                        return Err(format!(
                            "MCP server '{name}' was disconnected while connecting"
                        ));
                    }
                    if self.live_handle(&name).await.is_some() {
                        return Ok(false);
                    }
                    if let Some(record) = self.recent_failure(&name).await {
                        return Err(record.message);
                    }
                    // Leader was cancelled without recording a failure:
                    // loop once to take over as leader.
                    continue;
                }
                ConnectAttempt::Leader(notify) => {
                    // RAII: if this future is cancelled (caller timeout,
                    // task abort), the guard removes the connecting entry
                    // and wakes waiters instead of leaking it forever.
                    let mut guard = ConnectGuard::new(
                        Arc::clone(&self.connecting),
                        name.clone(),
                        Arc::clone(&notify),
                    );
                    let result = McpClient::connect(name.clone(), &config).await;
                    let outcome = match &result {
                        Ok(_) if self.epoch(&name) != epoch => Err(format!(
                            "MCP server '{name}' was disconnected while connecting"
                        )),
                        Ok(_) => Ok(true),
                        Err(error) => Err(format!("{error:#}")),
                    };
                    self.finish_connect(&name, notify, epoch, result).await;
                    guard.disarm();
                    return outcome;
                }
            }
        }
        Err(format!(
            "MCP server '{name}' connection attempt was cancelled repeatedly"
        ))
    }

    async fn recent_failure(&self, name: &str) -> Option<FailedConnectRecord> {
        if self.live_handle(name).await.is_some() {
            return None;
        }

        self.last_errors
            .read()
            .await
            .get(name)
            .filter(|record| record.failed_at.elapsed() < FAILED_CONNECT_RETRY_COOLDOWN)
            .cloned()
    }
}

/// Global pool singleton
static SHARED_POOL: tokio::sync::OnceCell<Arc<SharedMcpPool>> = tokio::sync::OnceCell::const_new();

/// Initialize the global shared MCP pool. Call once at daemon startup.
pub async fn init_shared_pool() -> Arc<SharedMcpPool> {
    SHARED_POOL
        .get_or_init(|| async {
            let pool = SharedMcpPool::from_default_config();
            Arc::new(pool)
        })
        .await
        .clone()
}

/// Get the global shared pool, if initialized.
pub fn get_shared_pool() -> Option<Arc<SharedMcpPool>> {
    SHARED_POOL.get().cloned()
}

#[cfg(test)]
mod tests {
    use super::{ConnectAttempt, ConnectGuard, SharedMcpPool};
    use crate::mcp::protocol::McpConfig;
    use std::sync::Arc;

    #[tokio::test]
    async fn begin_connect_deduplicates_concurrent_attempts() {
        let pool = Arc::new(SharedMcpPool::new(McpConfig::default()));

        let first = pool.begin_connect("demo").await;
        let second = pool.begin_connect("demo").await;

        let first_notify = match first {
            ConnectAttempt::Leader(notify) => notify,
            _ => panic!("first attempt should lead"),
        };
        let second_notify = match second {
            ConnectAttempt::Wait(notify) => notify,
            _ => panic!("second attempt should wait"),
        };

        assert!(Arc::ptr_eq(&first_notify, &second_notify));
    }

    #[tokio::test]
    async fn cancelled_leader_guard_removes_entry_and_wakes_waiters() {
        // Finding 9: dropping (cancelling) the leader must not leak the
        // connecting entry or leave waiters hanging.
        let pool = Arc::new(SharedMcpPool::new(McpConfig::default()));
        let leader_notify = match pool.begin_connect("demo").await {
            ConnectAttempt::Leader(notify) => notify,
            _ => panic!("first attempt should lead"),
        };
        let waiter_notify = match pool.begin_connect("demo").await {
            ConnectAttempt::Wait(notify) => notify,
            _ => panic!("second attempt should wait"),
        };
        let notified = Arc::clone(&waiter_notify).notified_owned();
        tokio::pin!(notified);
        notified.as_mut().enable();
        // Simulate leader cancellation: guard drops without finish_connect.
        drop(ConnectGuard::new(
            Arc::clone(&pool.connecting),
            "demo".to_string(),
            leader_notify,
        ));
        tokio::time::timeout(std::time::Duration::from_secs(2), notified)
            .await
            .expect("waiter must wake, not hang");
        assert!(
            pool.connecting
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty(),
            "connecting entry must be removed"
        );
        // Next attempt can lead again instead of waiting forever.
        assert!(matches!(
            pool.begin_connect("demo").await,
            ConnectAttempt::Leader(_)
        ));
    }

    #[tokio::test]
    async fn connect_all_skips_non_shared_servers() {
        // Issue #557: shared:false servers are owned per-session and must not
        // be spawned in the daemon-global pool. If the pool tried to connect
        // this nonexistent command it would show up as a failure.
        let mut config = McpConfig::default();
        config.servers.insert(
            "owned-only".to_string(),
            crate::mcp::protocol::McpServerConfig {
                project_source: None,
                command: "/nonexistent/alphacode-test-mcp-557".to_string(),
                args: vec![],
                env: Default::default(),
                headers: Default::default(),
                shared: false,
                transport: None,
                url: None,
                enabled: None,
                disabled: None,
                allowed_tools: None,
            },
        );
        let pool = SharedMcpPool::new(config);

        let (successes, failures) = pool.connect_all().await;
        assert_eq!(successes, 0);
        assert!(
            failures.is_empty(),
            "non-shared server must be skipped, got failures: {failures:?}"
        );
    }
}
