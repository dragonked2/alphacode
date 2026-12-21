//! Disk cache of MCP tool schemas (`~/.alphacode/mcp-schema-cache.json`).
//!
//! MCP servers connect on a background task and only expose their tool
//! schemas after a JSON-RPC `initialize` + `tools/list` round-trip. That means
//! a freshly spawned session cannot advertise any `mcp__*` tools until those
//! handshakes finish, forcing either a blocking startup or a late tool-snapshot
//! rebuild (an intentional provider prompt-cache miss; see #206).
//!
//! This cache lets us *advertise* a server's tools immediately at spawn using
//! the schemas observed the last time the server connected, so the very first
//! locked tool snapshot already contains them — zero cache miss in the common
//! case. The live connection still happens lazily/in the background, and the
//! actual `tools/call` waits for it (connect-on-first-call). After a real
//! connection completes we reconcile the live schemas back into this cache.
//!
//! Correctness guards:
//! - Each server's cached entry is keyed by a fingerprint of its *config*
//!   (command + args + env + shared). If the config changes, the fingerprint
//!   changes and the stale entry is ignored, so we never advertise tools for a
//!   server that has been reconfigured.
//! - The cache is a hint, not truth. On a real connection we replace the entry
//!   with the live schemas; if they drift, the tool registry reconciles and the
//!   one-shot late-registration rebuild (#206) surfaces the corrected set.

use super::protocol::{McpServerConfig, McpToolDef};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

const CACHE_FILE: &str = "mcp-schema-cache.json";
const CACHE_VERSION: u32 = 1;

/// One server's cached tool schemas plus the config fingerprint they were
/// observed under.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedServerSchemas {
    /// Fingerprint of the `McpServerConfig` these schemas were captured under.
    pub fingerprint: String,
    /// Tool definitions exactly as returned by the server's `tools/list`.
    pub tools: Vec<McpToolDef>,
}

/// On-disk representation of the whole cache.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpSchemaCache {
    version: u32,
    /// server name -> cached schemas
    servers: BTreeMap<String, CachedServerSchemas>,
}

impl Default for McpSchemaCache {
    fn default() -> Self {
        Self {
            version: CACHE_VERSION,
            servers: BTreeMap::new(),
        }
    }
}

/// Stable fingerprint of a server's launch configuration. Two configs that
/// would spawn/connect the same server (and therefore expose the same tools)
/// produce the same fingerprint; any meaningful change invalidates the cache.
pub fn fingerprint_config(config: &McpServerConfig) -> String {
    use std::collections::BTreeMap as SortedMap;
    use std::hash::{Hash, Hasher};

    // Use a deterministic hash over normalized fields. env is sorted so map
    // ordering does not affect the fingerprint.
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    config.command.hash(&mut hasher);
    for arg in &config.args {
        arg.hash(&mut hasher);
        // Separator so ["a","b"] and ["ab"] differ.
        0u8.hash(&mut hasher);
    }
    let sorted_env: SortedMap<&String, &String> = config.env.iter().collect();
    for (k, v) in sorted_env {
        k.hash(&mut hasher);
        v.hash(&mut hasher);
        0u8.hash(&mut hasher);
    }
    let sorted_headers: SortedMap<&String, &String> = config.headers.iter().collect();
    for (k, v) in sorted_headers {
        k.hash(&mut hasher);
        v.hash(&mut hasher);
        0u8.hash(&mut hasher);
    }
    config.shared.hash(&mut hasher);
    config.transport.hash(&mut hasher);
    config.url.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn cache_path() -> Option<PathBuf> {
    crate::storage::alphacode_dir()
        .ok()
        .map(|d| d.join(CACHE_FILE))
}

impl McpSchemaCache {
    /// Load the cache from disk, or return an empty cache on any error or if it
    /// does not exist yet (cold start).
    pub fn load() -> Self {
        let Some(path) = cache_path() else {
            return Self::default();
        };
        let Ok(content) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        match serde_json::from_str::<Self>(&content) {
            Ok(cache) if cache.version == CACHE_VERSION => cache,
            // Version mismatch or parse error: ignore and start fresh.
            _ => Self::default(),
        }
    }

    /// Return cached tools for `server` only if the cached fingerprint matches
    /// the current config. A mismatch means the server was reconfigured, so the
    /// stale schemas must not be advertised.
    pub fn tools_for(&self, server: &str, config: &McpServerConfig) -> Option<&[McpToolDef]> {
        if !config.can_auto_connect() || !config.is_supported_transport() {
            return None;
        }
        let entry = self.servers.get(server)?;
        if entry.fingerprint == fingerprint_config(config) {
            Some(&entry.tools)
        } else {
            None
        }
    }

    /// Insert/replace the cached schemas for a server. Returns true if the entry
    /// actually changed (new server, or different fingerprint/tools), so callers
    /// can avoid rewriting the file when nothing changed.
    pub fn update(
        &mut self,
        server: &str,
        config: &McpServerConfig,
        tools: Vec<McpToolDef>,
    ) -> bool {
        let fingerprint = fingerprint_config(config);
        let changed = match self.servers.get(server) {
            Some(existing) => {
                existing.fingerprint != fingerprint || !tool_defs_equal(&existing.tools, &tools)
            }
            None => true,
        };
        if changed {
            self.servers.insert(
                server.to_string(),
                CachedServerSchemas { fingerprint, tools },
            );
        }
        changed
    }

    /// Remove cached entries for servers no longer present in `current_servers`.
    /// Returns true if anything was pruned.
    pub fn retain_servers(&mut self, current_servers: &[String]) -> bool {
        let before = self.servers.len();
        let current: std::collections::HashSet<&str> =
            current_servers.iter().map(String::as_str).collect();
        self.servers
            .retain(|name, _| current.contains(name.as_str()));
        self.servers.len() != before
    }

    /// Persist the cache to disk (best effort). Errors are logged, not returned,
    /// because a failed cache write must never break MCP functionality.
    pub fn save(&self) {
        let Some(path) = cache_path() else {
            return;
        };
        if let Err(err) = crate::storage::write_json_fast(&path, self) {
            crate::logging::error(&format!(
                "MCP schema cache: failed to write {}: {}",
                path.display(),
                err
            ));
        }
    }

    /// Number of servers currently cached (for tests/diagnostics).
    pub fn server_count(&self) -> usize {
        self.servers.len()
    }
}

/// Structural equality of two tool-def lists (order-sensitive on name, but we
/// compare the full set so reordering by the server doesn't churn the cache).
fn tool_defs_equal(a: &[McpToolDef], b: &[McpToolDef]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    // Most servers return the same ordered list. Avoid cloning names and
    // serializing every schema just to discover that nothing changed.
    if a.iter().zip(b).all(|(a, b)| {
        a.name == b.name && a.description == b.description && a.input_schema == b.input_schema
    }) {
        return true;
    }
    let key = |t: &McpToolDef| {
        (
            t.name.clone(),
            t.description.clone(),
            t.input_schema.to_string(),
        )
    };
    let mut a_keys: Vec<_> = a.iter().map(key).collect();
    let mut b_keys: Vec<_> = b.iter().map(key).collect();
    a_keys.sort();
    b_keys.sort();
    a_keys == b_keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn config() -> McpServerConfig {
        serde_json::from_value(json!({"command": "example-server"})).unwrap()
    }

    #[test]
    fn disabled_or_unsupported_servers_do_not_advertise_cached_tools() {
        let mut config = config();
        let mut cache = McpSchemaCache::default();
        assert!(cache.update("example", &config, Vec::new()));
        assert!(cache.tools_for("example", &config).is_some());
        config.enabled = Some(false);
        assert!(cache.tools_for("example", &config).is_none());
        config.enabled = Some(true);
        config.transport = Some("http".into());
        assert!(cache.tools_for("example", &config).is_none());
    }

    #[test]
    fn transport_changes_invalidate_schema_fingerprint() {
        let mut config = config();
        let original = fingerprint_config(&config);
        config.url = Some("https://example.invalid/mcp".into());
        assert_ne!(fingerprint_config(&config), original);
    }

    #[test]
    fn unchanged_and_reordered_schemas_are_equal_but_schema_edits_are_not() {
        let tool = |name: &str| {
            serde_json::from_value::<McpToolDef>(json!({
                "name": name,
                "inputSchema": {"type": "object"}
            }))
            .unwrap()
        };
        let a = vec![tool("first"), tool("second")];
        assert!(tool_defs_equal(&a, &a));
        let mut b = vec![tool("second"), tool("first")];
        assert!(tool_defs_equal(&a, &b));
        b[0].input_schema = json!({"type": "string"});
        assert!(!tool_defs_equal(&a, &b));
    }
}
