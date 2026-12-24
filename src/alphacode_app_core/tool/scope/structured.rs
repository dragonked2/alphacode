//! Machine-readable structured scope source (JSON file).
//!
//! Scope used to arrive only as comma-separated pattern strings
//! (`ALPHACODE_RUN_SCOPE`, CLI target) or prose the model re-read every
//! turn. Neither carries an endpoint inventory, exclusions, or rate
//! limits in a form scope checks can consume directly. This module is the
//! structured source: one JSON document an operator (or a program's
//! published scope export, converted once) maintains, loaded and cached
//! here, producing the same [`ScopePolicy`] the gate already enforces
//! plus a typed endpoint list.
//!
//! Format (version 1):
//!
//! ```json
//! {
//!   "version": 1,
//!   "in_scope": ["*.example.test", "https://api.example.test/v1"],
//!   "out_of_scope": ["admin.example.test"],
//!   "endpoints": [
//!     {"method": "GET", "url": "https://api.example.test/v1/items", "auth": "user"},
//!     "https://api.example.test/v1/status"
//!   ],
//!   "excluded_vuln_classes": ["dos"],
//!   "max_rate_rps": 5,
//!   "max_concurrent": 2,
//!   "enforce": true
//! }
//! ```
//!
//! Rules that keep this fail-closed:
//!
//! * Unknown fields, an unknown `version`, an unparseable pattern, or a
//!   malformed endpoint reject the whole file — a typo must never silently
//!   widen or narrow scope (`ScopePolicy::from_lists` drops unparseable
//!   patterns, so every entry is validated here first).
//! * Each endpoint also contributes its URL as a URL-prefix in-scope rule,
//!   so an endpoints-only file authorizes exactly those prefixes and
//!   nothing else. Explicit `out_of_scope` rules still win over endpoints.
//! * Loading is an operator channel: nothing here is reachable from model
//!   tool input. [`install_structured_scope_file`] records an
//!   `operator_file:<path>` grant like the other operator channels.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, RwLock as StdRwLock};
use std::time::SystemTime;

use serde::Deserialize;

use crate::alphacode_security_core::scope_gate::{ScopeDecision, ScopePolicy};

use super::{ScopeGrant, set_session_scope_with_grant};

/// Only format version this loader accepts.
pub const STRUCTURED_SCOPE_VERSION: u32 = 1;
/// Bound on the scope document itself; scope is a list, not a corpus.
const MAX_SCOPE_FILE_BYTES: u64 = 1 << 20;
/// Bound per list (patterns, endpoints, classes).
const MAX_SCOPE_ENTRIES: usize = 4096;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StructuredScopeFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    in_scope: Vec<String>,
    #[serde(default)]
    out_of_scope: Vec<String>,
    #[serde(default)]
    endpoints: Vec<EndpointEntry>,
    #[serde(default)]
    excluded_vuln_classes: Vec<String>,
    #[serde(default)]
    max_rate_rps: u32,
    #[serde(default)]
    max_concurrent: u32,
    /// Fail closed on unmatched targets. Defaults to true: a structured
    /// scope file exists to bound an engagement.
    #[serde(default = "default_true")]
    enforce: bool,
}

fn default_version() -> u32 {
    STRUCTURED_SCOPE_VERSION
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum EndpointEntry {
    Url(String),
    Detailed(ScopeEndpoint),
}

/// One machine-readable in-scope endpoint.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopeEndpoint {
    /// HTTP method when the endpoint is method-specific (`GET`, `POST`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    pub url: String,
    /// Auth context the endpoint is exercised under, when declared
    /// (e.g. `anonymous`, `user`, `admin`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<String>,
}

/// A loaded structured scope: the enforceable policy plus the endpoint
/// inventory scope checks and hunt planning consume.
#[derive(Clone, Debug)]
pub struct StructuredScope {
    pub policy: ScopePolicy,
    pub endpoints: Vec<ScopeEndpoint>,
    pub source_path: PathBuf,
}

impl StructuredScope {
    /// Endpoint URLs as scope-check targets, in file order.
    pub fn endpoint_targets(&self) -> Vec<String> {
        self.endpoints
            .iter()
            .map(|endpoint| endpoint.url.clone())
            .collect()
    }

    /// Decide one target against this scope (exclusions win, then
    /// in-scope patterns and endpoint prefixes, then fail-closed).
    pub fn decide(&self, target: &str) -> ScopeDecision {
        crate::alphacode_security_core::scope_gate::decide(&self.policy, target)
    }

    /// One-line summary for grant/status surfaces.
    pub fn summary(&self) -> String {
        format!(
            "{} · {} endpoint(s) · {}",
            self.policy.summary(),
            self.endpoints.len(),
            self.source_path.display()
        )
    }
}

fn validate_patterns(list_name: &str, patterns: &[String]) -> Result<(), String> {
    if patterns.len() > MAX_SCOPE_ENTRIES {
        return Err(format!(
            "structured scope: {list_name} has {} entries (max {MAX_SCOPE_ENTRIES})",
            patterns.len()
        ));
    }
    for pattern in patterns {
        // Strict entry validation (Pass A): parse alone would accept
        // forms that widen or never match (host/path, IPv6 CIDR,
        // credentialed URL prefixes); the validator names the reason.
        if let Err(reason) = super::validate_scope_entry(pattern) {
            return Err(format!(
                "structured scope: invalid {list_name} pattern: {reason}; \
                 refusing the whole file rather than silently dropping it"
            ));
        }
    }
    Ok(())
}

fn validate_endpoint(endpoint: &ScopeEndpoint) -> Result<(), String> {
    let parsed = url::Url::parse(&endpoint.url).map_err(|_| {
        format!(
            "structured scope: endpoint url {:?} is not an absolute URL",
            endpoint.url
        )
    })?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(format!(
            "structured scope: endpoint url {:?} must be http(s) with a host and no embedded credentials",
            endpoint.url
        ));
    }
    if let Some(method) = &endpoint.method
        && (method.is_empty()
            || !method
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte == b'-'))
    {
        return Err(format!(
            "structured scope: endpoint method {method:?} must be an uppercase HTTP method token"
        ));
    }
    Ok(())
}

/// Parse and validate one structured scope document. Pure: no I/O, so the
/// format contract is unit-testable without a filesystem.
pub fn parse_structured_scope(text: &str, source_path: &Path) -> Result<StructuredScope, String> {
    let file: StructuredScopeFile = serde_json::from_str(text)
        .map_err(|error| format!("structured scope: invalid JSON document: {error}"))?;
    if file.version != STRUCTURED_SCOPE_VERSION {
        return Err(format!(
            "structured scope: unsupported version {} (this loader accepts {STRUCTURED_SCOPE_VERSION})",
            file.version
        ));
    }
    validate_patterns("in_scope", &file.in_scope)?;
    validate_patterns("out_of_scope", &file.out_of_scope)?;
    if file.endpoints.len() > MAX_SCOPE_ENTRIES
        || file.excluded_vuln_classes.len() > MAX_SCOPE_ENTRIES
    {
        return Err(format!(
            "structured scope: a list exceeds {MAX_SCOPE_ENTRIES} entries"
        ));
    }

    let mut endpoints = Vec::with_capacity(file.endpoints.len());
    for entry in file.endpoints {
        let endpoint = match entry {
            EndpointEntry::Url(url) => ScopeEndpoint {
                method: None,
                url,
                auth: None,
            },
            EndpointEntry::Detailed(endpoint) => endpoint,
        };
        validate_endpoint(&endpoint)?;
        endpoints.push(endpoint);
    }

    if file.in_scope.is_empty() && endpoints.is_empty() && file.out_of_scope.is_empty() {
        return Err(
            "structured scope: document declares no in_scope patterns, endpoints, or exclusions"
                .to_string(),
        );
    }

    // Endpoints are scope, not just inventory: each contributes its URL
    // prefix so an endpoints-only file authorizes exactly those prefixes.
    let mut in_scope = file.in_scope;
    for endpoint in &endpoints {
        if !in_scope.contains(&endpoint.url) {
            in_scope.push(endpoint.url.clone());
        }
    }
    let policy = ScopePolicy::from_lists(
        &in_scope,
        &file.out_of_scope,
        file.enforce,
        &file.excluded_vuln_classes,
        file.max_rate_rps,
        file.max_concurrent,
    );
    Ok(StructuredScope {
        policy,
        endpoints,
        source_path: source_path.to_path_buf(),
    })
}

struct CachedScope {
    modified: Option<SystemTime>,
    len: u64,
    scope: Arc<StructuredScope>,
}

/// Process-wide cache keyed by canonical path. Invalidation is by
/// (mtime, length) checked on every load: an operator editing the scope
/// file mid-engagement gets the new policy on the next load, and
/// [`invalidate_structured_scope_cache`] forces it unconditionally.
static STRUCTURED_SCOPE_CACHE: LazyLock<StdRwLock<HashMap<PathBuf, CachedScope>>> =
    LazyLock::new(|| StdRwLock::new(HashMap::new()));

/// Load (or return the cached parse of) a structured scope file.
///
/// A file that fails validation is an error and is never cached, so
/// fixing the file and reloading works without a restart; a previously
/// cached good parse is left in place for other sessions but is not
/// returned for a changed file.
pub fn load_structured_scope_file(path: &Path) -> Result<Arc<StructuredScope>, String> {
    let canonical = std::fs::canonicalize(path)
        .map_err(|error| format!("structured scope: cannot read {}: {error}", path.display()))?;
    let metadata = std::fs::metadata(&canonical)
        .map_err(|error| format!("structured scope: cannot stat {}: {error}", path.display()))?;
    if metadata.len() > MAX_SCOPE_FILE_BYTES {
        return Err(format!(
            "structured scope: {} is {} bytes (max {MAX_SCOPE_FILE_BYTES})",
            path.display(),
            metadata.len()
        ));
    }
    let modified = metadata.modified().ok();
    {
        let cache = STRUCTURED_SCOPE_CACHE
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(cached) = cache.get(&canonical)
            && cached.modified == modified
            && cached.len == metadata.len()
        {
            return Ok(Arc::clone(&cached.scope));
        }
    }
    let text = std::fs::read_to_string(&canonical)
        .map_err(|error| format!("structured scope: cannot read {}: {error}", path.display()))?;
    let scope = Arc::new(parse_structured_scope(&text, &canonical)?);
    let mut cache = STRUCTURED_SCOPE_CACHE
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.insert(
        canonical,
        CachedScope {
            modified,
            len: metadata.len(),
            scope: Arc::clone(&scope),
        },
    );
    Ok(scope)
}

/// Drop the cached parse for one path (or, with `None`, every path), so
/// the next load re-reads the file even if mtime/length look unchanged.
pub fn invalidate_structured_scope_cache(path: Option<&Path>) {
    let mut cache = STRUCTURED_SCOPE_CACHE
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match path {
        Some(path) => {
            let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
            cache.remove(&key);
        }
        None => cache.clear(),
    }
}

/// Operator-channel install: load a structured scope file and install it
/// as the session's engagement scope with an `operator_file:` grant.
/// Returns the loaded scope so the caller can surface its endpoint list.
pub fn install_structured_scope_file(
    session_id: &str,
    path: &Path,
) -> Result<Arc<StructuredScope>, String> {
    let scope = load_structured_scope_file(path)?;
    let grant = ScopeGrant::new(
        format!("operator_file:{}", scope.source_path.display()),
        &scope.policy,
    );
    set_session_scope_with_grant(session_id, scope.policy.clone(), grant);
    Ok(scope)
}
