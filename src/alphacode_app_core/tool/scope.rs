//! Per-session engagement-scope enforcement, wired in front of every tool call.
//!
//! [`alphacode_security_core::scope_gate`](crate::alphacode_security_core::scope_gate)
//! is the deterministic decision function — "is this host in scope?" — and it is
//! pure: no I/O, no tool registry, no provider, no model. This module is the
//! *wiring* that turns it into a gate rather than a library nobody calls.
//!
//! Why this has to live at the registry rather than inside each tool:
//!
//! * There are more than thirty tools that put bytes on the wire. Wiring scope
//!   into each one means the thirty-first is the one that forgets, and the
//!   thirty-first is a tool that does not exist yet.
//! * `Registry::execute` is the only funnel. The agent loop, the batch
//!   scheduler, the SDK bridge and the harness server all reach the network
//!   through it, so a check here is checkable by a single caller and cannot be
//!   skipped by a subagent.
//! * The decision must not be negotiable from the model side. A tool reading
//!   its own policy would be a policy the model's own arguments can influence;
//!   this gate reads only the session policy and the raw call arguments.
//!
//! Three properties this module is responsible for:
//!
//! 1. **Centralization.** One function, [`enforce_call`], runs in front of every
//!    tool. Tools do not get an opinion.
//! 2. **Fail-closed when an allowlist exists.** If a session declares
//!    in-scope targets and enforcement is on, a target matching no rule is
//!    denied. Without an allowlist there is nothing to fail closed against, so
//!    only explicit exclusions are enforced — that keeps ordinary coding
//!    sessions, which never declare a scope, completely unaffected.
//! 3. **Redirects cannot widen the engagement.** [`check_redirect`] re-evaluates
//!    every hop against the same policy, so an allowed origin cannot redirect
//!    the agent into an out-of-scope host.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, RwLock as StdRwLock};

use serde_json::Value;

use crate::alphacode_command_risk::{SHELL_COMMANDS, WRAPPER_COMMANDS, WRAPPER_FLAGS_WITH_VALUES};
use crate::alphacode_security_core::probe_runtime::HostRateLimiter;
use crate::alphacode_security_core::scope_gate::{ScopeDecision, ScopePolicy, mismatch_hint};
use crate::tool::ToolContext;

/// Machine-readable structured scope source (JSON file load + cache).
#[path = "scope/structured.rs"]
pub mod structured;

/// Record of an operator scope grant: the channel that carried the
/// operator's declaration and a summary of what was declared. Never
/// constructed from model-supplied tool input — the only constructors
/// are operator channels (CLI target, `ALPHACODE_RUN_SCOPE` env,
/// restored saved engagement).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ScopeGrant {
    /// Granting channel, e.g. `operator_env:ALPHACODE_RUN_SCOPE`,
    /// `operator_cli`, `restored_engagement`.
    pub source: String,
    /// One-line summary of the granted policy (`ScopePolicy::summary`).
    pub summary: String,
    /// RFC 3339 instant the grant was recorded.
    pub granted_at: String,
}

impl ScopeGrant {
    pub fn new(source: impl Into<String>, policy: &ScopePolicy) -> Self {
        Self {
            source: source.into(),
            summary: policy.summary(),
            granted_at: chrono::Utc::now().to_rfc3339(),
        }
    }
}

/// Per-session scope policy plus the sticky decision cache.
#[derive(Clone, Debug, Default)]
struct SessionScopeState {
    /// Absent means "no engagement scope installed" — every network tool is
    /// allowed through (subject to its own SSRF guard). Present means the
    /// centralized gate applies to every network tool call in this session.
    policy: Option<ScopePolicy>,
    /// Who granted the installed policy, when the installing path
    /// recorded it. Scope is operator-granted or it is nothing: this
    /// record is what lets a finalized finding say "verified against
    /// the operator's declared scope (source: …)" instead of merely
    /// "a policy happened to be installed", and what distinguishes an
    /// operator grant from a policy restored out of saved state.
    grant: Option<ScopeGrant>,
    /// Cache of raw target -> decision so repeat probes of the same host do not
    /// re-parse rules. The cache is bounded to prevent unbounded growth on a
    /// long recon run.
    decisions: HashMap<String, ScopeDecision>,
    /// Live network permits for this session (rate/concurrency budget).
    permits: SessionPermits,
    /// Per-host pacing for this session, built from the installed policy
    /// (policy rate as the default profile, plus explicit per-host
    /// profiles). Rebuilt whenever the policy changes, so a new rate does
    /// not keep waiting on buckets accrued under the old one.
    host_limiter: Arc<HostRateLimiter>,
}

/// Rate/concurrency budget for network tools, keyed by session.
#[derive(Clone, Debug, Default)]
struct SessionPermits {
    /// Number of network calls currently in flight for this session.
    in_flight: usize,
    /// The earliest instant at which the *next* admission may start.
    ///
    /// This is a reservation, not a record of the previous admission. Two
    /// concurrent callers that both read "last admitted at T" would both compute
    /// the same wait, sleep together, and be admitted together — the declared
    /// rate was only honoured for strictly serial callers. Reserving the next
    /// slot while holding the write lock makes the spacing hold under
    /// concurrency, which is the case `max_rate_rps` exists for.
    next_admission: Option<std::time::Instant>,
}

static SESSION_SCOPES: LazyLock<StdRwLock<HashMap<String, SessionScopeState>>> =
    LazyLock::new(|| StdRwLock::new(HashMap::new()));

/// A process-wide counter of in-flight network permits across *all* sessions.
///
/// This is the global concurrency budget the engagement rules declare: even a
/// swarm of parallel subagents cannot exceed it, so a single session cannot
/// accidentally saturate a target's rate limit by spawning many workers.
static GLOBAL_IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

/// Small bounded decision cache. 4096 entries covers a realistic recon session
/// (reddit-scale asset lists) while staying tiny.
///
/// The bound is enforced by evicting a *single* entry when a new decision
/// would exceed it (see [`cache_decision`]), not by clearing the whole map:
/// the previous clear-on-overflow was a cache cliff — the first target past
/// 4096 discarded every cached verdict at once, so a long recon run fell off
/// a performance ledge (every subsequent known host was re-decided against
/// the policy) and, worse, the cliff was silent, so the run simply got
/// slower at exactly the scale the cache exists for. Decisions are a pure
/// function of the installed policy, and `set_session_scope` already clears
/// the map when the policy changes, so evicting one arbitrary entry can
/// never resurrect a stale verdict — the worst case is one re-decision.
const MAX_CACHED_DECISIONS: usize = 4096;
/// Default global network concurrency cap when no scope is configured. Kept
/// high enough that ordinary multi-tool sessions are not throttled.
const DEFAULT_GLOBAL_MAX_CONCURRENT: usize = 64;

/// Tool classes whose input is (or contains) a network target.
///
/// Deliberate exclusion: `websearch` is *not* a network tool for scope
/// purposes. A search call contacts the search *provider*, not the
/// engagement target — the query terms leave for the provider's API, but no
/// request reaches any host the engagement is about, so there is no target
/// to gate and no per-target pacing to apply. Hosts that surface in search
/// *results* are gated later, when a network tool here actually contacts
/// them. (W-19)
pub(crate) fn is_network_tool(tool: &str) -> bool {
    matches!(
        tool,
        "webfetch"
            // `recon_js` fetches bundles and follows chunk references, so it puts
            // bytes on the wire like any other fetch tool. It was missing from
            // this list, which meant a fail-closed engagement gated `webfetch`
            // while the bundle miner could reach any host it liked — the same
            // "the gate taxed the honest path, not the bypass" shape as the
            // raw-wire omission above.
            | "recon_js"
            | "ctf_web_recon"
            | "httpflow"
            // The raw-wire tool was absent here, so in a fail-closed
            // engagement it bypassed scope *and* pacing entirely while
            // the managed client was gated — the gate taxed the honest
            // path, not the bypass (audit P7). Its destinations are
            // extracted specially in `all_targets_from_input`: the URL
            // and the `connect_to` TCP target, never the `host` header
            // override (vhost probing against an in-scope connection is
            // legitimate technique, not egress).
            | "http"
            | "scrapling"
            | "dalfox"
            | "sqlmap"
            | "feroxbuster"
            | "gobuster"
            | "katana"
            | "nikto"
            | "cariddi"
            | "gospider"
            | "hakrawler"
            | "corsy"
            | "crlfuzz"
            | "httpx"
            | "httprobe"
            | "ffuf"
            | "nuclei"
            | "nmap"
            | "naabu"
            | "dnsx"
            | "meg"
            | "subfinder"
            | "amass"
            | "assetfinder"
            | "gau"
            | "waybackurls"
            | "kxss"
            | "qsreplace"
            | "gf"
            // Typed probes put bytes on the wire like httpflow; the
            // destination is the generic `url` target key. `origin`
            // and `host_override` are header values sent *to* that
            // destination, deliberately not target keys.
            | "probe"
    )
}

/// Programs that can put bytes on the wire when run through the `bash` tool.
///
/// `bash` is not in [`is_network_tool`] because most shell commands are local
/// (`cargo test`, `git status`, `rg`), and gating those would be false friction
/// in every scoped session. Instead each command segment's program is matched
/// here, and only network segments are checked.
const SHELL_NETWORK_PROGRAMS: &[&str] = &[
    "curl",
    "curl.exe",
    "wget",
    "wget.exe",
    "nc",
    "ncat",
    "netcat",
    "socat",
    "ssh",
    "scp",
    "sftp",
    "ftp",
    "telnet",
    "dig",
    "nslookup",
    "host",
    "ping",
    "tracert",
    "traceroute",
    "openssl",
    "httpx",
    "httprobe",
    "nuclei",
    "nmap",
    "naabu",
    "ffuf",
    "feroxbuster",
    "gobuster",
    "nikto",
    "sqlmap",
    "dalfox",
    "katana",
    "gospider",
    "hakrawler",
    "subfinder",
    "amass",
    "assetfinder",
    "dnsx",
    "gau",
    "waybackurls",
    "meg",
    "kxss",
    "qsreplace",
    "cariddi",
    "corsy",
    "crlfuzz",
    "gf",
];

/// Interpreters whose inline code (`python3 -c '...'`, `node -e '...'`)
/// is a network program in disguise. They are *not* in
/// [`SHELL_NETWORK_PROGRAMS`]: their operands are code and script
/// paths, not destinations, so the generic operand scan would treat
/// `exploit.py` as a hostname. Inline code is scanned for literal
/// URLs instead (see `collect_interpreter_targets`); a script *file*
/// operand is not read, exactly like `sh script.sh`. Inline code that
/// plainly does network I/O but names no literal destination is a
/// dynamic target, refused on the same terms as `curl "$TARGET"`.
const SHELL_INTERPRETER_PROGRAMS: &[&str] = &[
    "python",
    "python3",
    "python.exe",
    "python3.exe",
    "node",
    "nodejs",
    "node.exe",
    "perl",
    "perl.exe",
    "ruby",
    "ruby.exe",
];

/// Substrings that mark inline interpreter code as doing network I/O.
/// Deliberately broad: a false positive only matters when the code
/// also names no literal URL, and then the refusal message tells the
/// caller to write the target literally.
const INTERPRETER_NETWORK_MARKERS: &[&str] = &[
    "requests.",
    "urllib",
    "http.client",
    "httplib",
    "socket",
    "fetch(",
    "axios",
    "http.get",
    "https.get",
    "http.request",
    "https.request",
    "net::http",
    "open-uri",
    "lwp::",
    "io::socket",
    "tcpclient",
    "curl_",
    "urlopen",
    "websocket",
];

/// Flags whose following token is a value, not a destination.
///
/// Without this table `curl -H 'Accept: */*' https://in-scope.test` would treat
/// the header value as a candidate target and `curl -o out.html URL` would treat
/// the local output path as one. Over-collecting values only causes false
/// denials, so the table stays explicit and the fallback stays conservative.
const SHELL_VALUE_FLAGS: &[&str] = &[
    "-H",
    "--header",
    "-d",
    "--data",
    "--data-raw",
    "--data-binary",
    "--data-urlencode",
    "-X",
    "--request",
    "-u",
    "--user",
    "-b",
    "--cookie",
    "-c",
    "--cookie-jar",
    "-o",
    "--output",
    "-w",
    "--write-out",
    "-A",
    "--user-agent",
    "-e",
    "--referer",
    "-F",
    "--form",
    "-T",
    "--upload-file",
    "-x",
    "--proxy",
    "-m",
    "--max-time",
    "--connect-timeout",
    "-t",
    "--threads",
    "-p",
    "--ports",
    "--wordlist",
    "-r",
    "--rate-limit",
    "-rl",
    "-timeout",
    "-concurrency",
    "--concurrency",
    "--output-dir",
];

/// Flags naming a file whose lines are destinations (`httpx -l targets.txt`).
const SHELL_LIST_FLAGS: &[&str] = &["-l", "--list", "-iL", "-list"];

/// Whether a tool runs caller-supplied shell commands.
pub(crate) fn is_shell_tool(tool: &str) -> bool {
    matches!(tool, "bash")
}

/// Install (or replace) the engagement scope for a session. Pass `None` to
/// remove enforcement entirely for a session (used when a session is not in
/// bug-bounty mode).
pub fn set_session_scope(session_id: &str, policy: Option<ScopePolicy>) {
    let mut scopes = SESSION_SCOPES.write().unwrap_or_else(|p| p.into_inner());
    // W-04: uninstalling a scope that was never installed must not create a
    // state entry just to hold `None`. Entries live for the whole process
    // unless `clear_session_scope` runs, so a `None` install for an unknown
    // session would leak one map entry per such session forever. Behaviour
    // is unchanged: with no entry, `session_scope_policy` returns `None`
    // and `session_host_limiter` falls back to the same default limiter an
    // entry with `policy: None` would have built.
    if policy.is_none() && !scopes.contains_key(session_id) {
        return;
    }
    let entry = scopes.entry(session_id.to_string()).or_default();
    entry.host_limiter = Arc::new(
        policy
            .as_ref()
            .map(ScopePolicy::host_rate_limiter)
            .unwrap_or_default(),
    );
    entry.policy = policy;
    // A bare install carries no grant record; `set_session_scope_with_grant`
    // re-attaches one immediately after. Clearing here keeps a stale
    // grant from describing a policy it did not grant.
    entry.grant = None;
    // A policy change invalidates cached decisions so stale allow/deny results
    // cannot survive an updated config.
    entry.decisions.clear();
    // In-flight accounting stays (those calls are still running), but the
    // admission schedule belongs to the *old* rate and must not delay the new
    // one. Without this, switching from 1 req/s to a higher rate would keep
    // waiting on a reservation made under the previous policy.
    entry.permits.next_admission = None;
}

/// Install a policy together with its operator-grant record. This is
/// the install path operator channels use; the grant is recorded so
/// finalize/report surfaces can name who authorized the scope.
pub fn set_session_scope_with_grant(session_id: &str, policy: ScopePolicy, grant: ScopeGrant) {
    set_session_scope(session_id, Some(policy));
    let mut scopes = SESSION_SCOPES.write().unwrap_or_else(|p| p.into_inner());
    if let Some(entry) = scopes.get_mut(session_id) {
        entry.grant = Some(grant);
    }
}

/// Restore a session's scope to a previously captured policy/grant pair.
///
/// Exists for authorize rollback: installing a new policy and then
/// failing to record it in the engagement checkpoint must not leave the
/// registry enforcing a scope the durable record says was never
/// installed (or vice versa). `None`/`None` removes the entry entirely,
/// matching [`clear_session_scope`].
pub fn restore_session_scope(
    session_id: &str,
    policy: Option<ScopePolicy>,
    grant: Option<ScopeGrant>,
) {
    match (policy, grant) {
        (Some(policy), Some(grant)) => set_session_scope_with_grant(session_id, policy, grant),
        (Some(policy), None) => set_session_scope(session_id, Some(policy)),
        (None, _) => clear_session_scope(session_id),
    }
}

/// The recorded operator grant for a session's installed policy, if
/// the installing path recorded one.
pub fn session_scope_grant(session_id: &str) -> Option<ScopeGrant> {
    SESSION_SCOPES
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .get(session_id)
        .and_then(|state| state.grant.clone())
}

/// Remove a session's scope state entirely.
///
/// Production teardown: `handle_client` in
/// `crate::alphacode_app_core::server::client_lifecycle` calls this when a
/// client connection ends, so per-session entries do not accumulate for the
/// life of the server process (W-04).
pub fn clear_session_scope(session_id: &str) {
    SESSION_SCOPES
        .write()
        .unwrap_or_else(|p| p.into_inner())
        .remove(session_id);
}

/// Test-only view of whether the session map currently holds an entry.
#[cfg(test)]
fn session_scope_entry_present(session_id: &str) -> bool {
    SESSION_SCOPES
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .contains_key(session_id)
}

/// Whether `target` is explicitly user-directed for this session: the
/// session carries an engagement scope the user declared, and the
/// target matches one of its in-scope patterns (an out-of-scope match
/// or no match is not user direction). This is the one signal that can
/// distinguish "the user pointed the tool at their own lab" from "the
/// tool chose this target itself" — webfetch uses it to permit
/// loopback fetches against a user-declared local target while keeping
/// its SSRF guard fail-closed for everything else.
pub fn is_user_directed(session_id: &str, target: &str) -> bool {
    let Some(policy) = session_scope_policy(session_id) else {
        return false;
    };
    matches!(
        crate::alphacode_security_core::scope_gate::decide(&policy, target),
        crate::alphacode_security_core::scope_gate::ScopeDecision::Allowed { .. }
    )
}

/// Resolve the current policy for a session.
pub fn session_scope_policy(session_id: &str) -> Option<ScopePolicy> {
    SESSION_SCOPES
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .get(session_id)
        .and_then(|s| s.policy.clone())
}

/// Resolve the per-host pacing limiter for a session. Sessions without
/// installed scope state get a process-wide default limiter (1 req/s,
/// burst 1 per host) — the behaviour the hardcoded limiter had before
/// profiles existed — so a guarded session that never installed a policy
/// is paced exactly as it was.
pub fn session_host_limiter(session_id: &str) -> Arc<HostRateLimiter> {
    static DEFAULT_LIMITER: LazyLock<Arc<HostRateLimiter>> =
        LazyLock::new(|| Arc::new(HostRateLimiter::default()));
    SESSION_SCOPES
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .get(session_id)
        .map(|state| state.host_limiter.clone())
        .unwrap_or_else(|| DEFAULT_LIMITER.clone())
}

/// Extract the best single target for a scope check from raw tool input.
/// Returns `None` for tools with no obvious single URL (batch tools, list-file
/// tools, local file tools). The registry-level gate only needs *a* target;
/// per-tool enforcement re-checks each real hostname at execution time.
/// Input keys whose value names a network target.
const TARGET_KEYS: &[&str] = &[
    "url",
    "urls",
    "uri",
    "link",
    "href",
    "target_url",
    "request_url",
    "target",
    "targets",
    "host",
    "hosts",
    "hostname",
    "domain",
    "resource",
    "location",
    "site",
    "website",
    "page",
    "u",
    "t",
    "d",
];

/// Input keys whose value is a local file containing targets.
///
/// Recon is usually driven from a list file (`httpx -l targets.txt`), so a gate
/// that only reads inline arguments sees no target at all and waves the call
/// through. The file is opened at gate time, bounded, so its contents are held
/// to the same policy as inline targets.
const TARGET_FILE_KEYS: &[&str] = &["list", "input", "f", "input_file", "target_file"];

/// Lines read from a target-list file. A larger file is bulk work the gate
/// should not second-guess line by line; the head is checked and the remainder
/// is the caller's responsibility.
const MAX_TARGET_FILE_LINES: usize = 2048;

/// Bytes read from a target-list file.
const MAX_TARGET_FILE_BYTES: u64 = 1 << 20;

/// Marker appended to a truncated target list so the gate fails closed instead
/// of treating an unscanned tail as empty.
///
/// A sentinel cannot collide with a real target: hostnames may not contain `<`
/// or `>`, and a URL containing them would be percent-encoded by the time a
/// scanner read it.
const SCOPE_TRUNCATED_SENTINEL: &str = "<scope:truncated>";

/// Whether a raw argument value looks like a network target.
///
/// Guards the short key aliases (`u`, `t`, `d`), which several tools use for
/// unrelated things: `katana`'s old `d` field was a depth integer, and treating
/// `3` as a host would deny a call that never left the machine.
fn looks_like_target(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return false;
    }
    if trimmed.contains("://") {
        return true;
    }
    // A bare hostname or IP has a dot or a colon. A filesystem path has a dot
    // too, so separators are what actually distinguish the two.
    (trimmed.contains('.') || trimmed.contains(':'))
        && !trimmed.contains('/')
        && !trimmed.contains('\\')
}

/// Every target a call names: inline arguments first, then target-list files.
///
/// The gate evaluates each entry. Checking only the first is what let
/// `{"targets": ["in-scope.test", "out-of-scope.test"]}` through, which is the
/// ordinary shape of a recon call rather than an exotic one.
pub(crate) fn all_targets_from_input(tool: &str, input: &Value) -> Vec<String> {
    let Some(obj) = input.as_object() else {
        return Vec::new();
    };
    if tool == "http" {
        // The raw-wire tool's real destinations are the URL authority
        // and the `connect_to` TCP override. `host`/`server_name` are
        // header/TLS-name overrides sent *to* that destination —
        // gating them would refuse vhost and SNI probing against an
        // in-scope connection, while missing `connect_to` would let
        // an in-scope URL launder a connection anywhere.
        let mut targets = Vec::new();
        if let Some(url) = obj.get("url").and_then(Value::as_str) {
            targets.push(url.trim().to_string());
        }
        if let Some(connect_to) = obj.get("connect_to").and_then(Value::as_str) {
            let connect_to = connect_to.trim();
            if !connect_to.is_empty() {
                targets.push(connect_to.to_string());
            }
        }
        targets.sort();
        targets.dedup();
        return targets;
    }
    let mut targets: Vec<String> = Vec::new();

    for (key, value) in obj {
        let lower = key.to_ascii_lowercase();
        if TARGET_FILE_KEYS.contains(&lower.as_str()) {
            if let Some(path) = value.as_str() {
                targets.extend(targets_from_file(path));
            }
            continue;
        }
        if !TARGET_KEYS.contains(&lower.as_str()) {
            continue;
        }
        collect_target_values(value, &mut targets);
    }

    targets.sort();
    targets.dedup();
    targets
}

fn collect_target_values(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => {
            if looks_like_target(s) {
                out.push(s.trim().to_string());
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_target_values(item, out);
            }
        }
        Value::Object(map) => {
            for (key, nested) in map {
                let lower = key.to_ascii_lowercase();
                if TARGET_KEYS.contains(&lower.as_str())
                    || TARGET_FILE_KEYS.contains(&lower.as_str())
                {
                    collect_target_values(nested, out);
                }
            }
        }
        _ => {}
    }
}

/// Read a target-list file, bounded.
///
/// An unreadable path contributes no targets: the tool itself will fail on it,
/// and failing the gate on a file the tool never opens would block valid calls.
///
/// Truncation is *not* silent. The gate is handed [`SCOPE_TRUNCATED_SENTINEL`]
/// so it can escalate; treating the cap as "the rest may be anything, let the
/// tool decide" would let a recon list place every out-of-scope host after line
/// [`MAX_TARGET_FILE_LINES`] and reach it.
fn targets_from_file(path: &str) -> Vec<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed == "-" {
        return Vec::new();
    }
    let Ok(file) = std::fs::File::open(trimmed) else {
        return Vec::new();
    };
    let reader = std::io::BufReader::new(file);
    let reader = std::io::Read::take(reader, MAX_TARGET_FILE_BYTES);
    let mut out = Vec::new();
    let mut truncated = false;
    for line in std::io::BufRead::lines(reader) {
        let Ok(line) = line else {
            // A read error mid-file leaves the remainder unknown, exactly like
            // hitting the cap.
            truncated = true;
            break;
        };
        if out.len() >= MAX_TARGET_FILE_LINES {
            truncated = true;
            break;
        }
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        out.push(line.to_string());
    }
    if truncated {
        out.push(SCOPE_TRUNCATED_SENTINEL.to_string());
    }
    out
}

fn target_list_truncated_message(tool: &str) -> String {
    format!(
        "Engagement scope block: `{tool}` was given a target list longer than the \
         scope gate scans ({MAX_TARGET_FILE_LINES} targets / {MAX_TARGET_FILE_BYTES} bytes), \
         so part of it could not be checked against the authorized scope. \
         Split the list into smaller files, or narrow the scope so the whole list is \
         in-scope, and retry."
    )
}

/// Marker returned when a shell segment's destination is only known at run
/// time (for example `curl "$TARGET"` or `curl $(cat url.txt)`).
///
/// Refusing these is the fail-closed choice: the gate cannot decide whether the
/// destination is in scope, and "unknown" must not silently mean "allowed".
const SHELL_DYNAMIC_TARGET: &str = "<shell:dynamic-target>";

/// Whether a word is a shell expansion whose value is not statically knowable.
fn is_dynamic_word(word: &str) -> bool {
    if word.contains("$(") || word.contains('`') || word.contains('$') {
        return true;
    }
    // Windows `cmd.exe` expands `%NAME%`. Require the closing delimiter so a
    // literal percent in a URL-encoded path (`/a%20b`) is not mistaken for one.
    match (word.find('%'), word.rfind('%')) {
        (Some(first), Some(last)) if last > first + 1 => {
            let name = &word[first + 1..last];
            !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        }
        _ => false,
    }
}

/// Tools that reach the network through a destination field but are deliberately
/// *not* classified as scanners.
///
/// They are excluded from [`is_network_tool`] because that predicate also drives
/// request pacing and probe-burst accounting: `open report.pdf` is a local file
/// operation and must not consume a network permit or be delayed by
/// `max_rate_rps`. Scope enforcement still applies to the network destination
/// when one is actually present.
const DESTINATION_URL_TOOLS: &[&str] = &["browser", "open"];

/// Network URLs a destination-field tool would actually load.
///
/// Only absolute `http`/`https`/`ws`/`wss` URLs count. A local path, a `file:`
/// URL or a `mailto:` target opens nothing on the network and must not be gated.
fn destination_urls(input: &Value) -> Vec<String> {
    let mut urls = Vec::new();
    let Some(object) = input.as_object() else {
        return urls;
    };
    for key in ["url", "target", "uri", "href", "link"] {
        let Some(value) = object.get(key).and_then(Value::as_str) else {
            continue;
        };
        let Ok(parsed) = url::Url::parse(value.trim()) else {
            continue;
        };
        if matches!(parsed.scheme(), "http" | "https" | "ws" | "wss") {
            urls.push(value.trim().to_string());
        }
    }
    urls
}

// Wrapper programs that run another program as one of their arguments are
// unwrapped before classification, using [`WRAPPER_COMMANDS`] from
// `alphacode_command_risk` — the single source of truth both gates read.
// Without unwrapping, the *wrapper* is the segment's program, it is not in
// [`SHELL_NETWORK_PROGRAMS`], and the segment is waved through:
// `env curl https://out-of-scope.test`,
// `sudo nuclei -u https://out-of-scope.test`, `timeout 10 curl ...` and
// `xargs curl ...` were all complete scope bypasses. (This module used to
// carry its own copy of the table; the copies could drift, so there is now
// exactly one list, and a drift test below pins the shared behaviour.)
//
// Wrapper options that consume the following word as their value likewise
// come from [`WRAPPER_FLAGS_WITH_VALUES`] (`nice -n 10`, `sudo -u nobody`,
// `timeout -s KILL`).

/// Extra value-taking flags for `xargs`, whose grammar the generic table
/// does not cover (`xargs -I {} curl ...`, `xargs -P 4 curl ...`). `-I`'s
/// replacement string in particular must be consumed, or it is mistaken
/// for the wrapped program.
const XARGS_FLAGS_WITH_VALUES: &[&str] = &[
    "-I",
    "-i",
    "-n",
    "-P",
    "-L",
    "-s",
    "-E",
    "-d",
    "--max-args",
    "--max-procs",
    "--max-chars",
    "--replace",
    "--delimiter",
    "--eof",
];

/// Whether `program` is a shell or string evaluator whose real program is
/// the *contents* of an inline `-c` / `-Command` string, so the string is
/// re-parsed as a command line of its own: `sh -c 'nuclei -u
/// https://evil.test'` names its destination inside the quotes, and a gate
/// that only looks at the outer segment sees a program (`sh`) that is not a
/// network program.
///
/// The list is [`SHELL_COMMANDS`] from `alphacode_command_risk` (the single
/// source of truth) minus `source`: `source` runs a *file*, not an inline
/// string, so there is no script text on the command line to re-parse.
fn is_shell_script_program(program: &str) -> bool {
    program != "source" && SHELL_COMMANDS.contains(&program)
}

/// Deepest wrapper/shell nesting the gate will unwrap before giving up.
/// `sh -c 'sh -c ...'` chains are legitimate to a couple of levels; past
/// this the destination is treated as unknown rather than chased forever.
const MAX_SHELL_NESTING_DEPTH: usize = 4;

/// Whether a word is a `NAME=value` environment assignment rather than a
/// word, mirroring `alphacode_command_risk::is_assignment`: the name must
/// be a valid shell identifier, so a path argument like `a=b.txt` is not
/// swallowed.
fn is_shell_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The program name without its directory, lowercased — the same
/// normalisation `alphacode_command_risk::Token::basename` applies.
fn shell_program_name(word: &str) -> String {
    word.rsplit(['/', '\\'])
        .next()
        .unwrap_or(word)
        .to_ascii_lowercase()
}

/// Whether `word` is a flag that names the *target* for `program`, as
/// opposed to a value flag.
///
/// [`SHELL_VALUE_FLAGS`] is shared across programs, and its `-u` entry is
/// curl's `--user` credential flag. For the scanners below `-u` is the
/// destination itself (`nuclei -u URL`, `sqlmap -u URL`, `dalfox -u URL`),
/// so treating it as a value flag would consume and discard exactly the
/// target the gate exists to check.
fn is_shell_target_flag(program: &str, word: &str) -> bool {
    if matches!(word, "-target" | "--target" | "--target-url" | "--url") {
        return true;
    }
    word == "-u"
        && matches!(
            program,
            "nuclei" | "dalfox" | "sqlmap" | "kxss" | "crlfuzz" | "corsy" | "katana" | "httpx"
        )
}

/// Network destinations named by one shell command line.
///
/// Only segments whose program is in [`SHELL_NETWORK_PROGRAMS`] contribute, so
/// ordinary local shell work is never gated. Within such a segment:
///
/// * `-l`/`--list` reads the named file with the same bounds as
///   [`targets_from_file`], resolved against the session working directory
///   because that is the directory the tool itself runs in;
/// * tokens consumed by [`SHELL_VALUE_FLAGS`] are data (headers, bodies, output
///   paths, credentials) and contribute nothing;
/// * a remaining operand that resolves to an existing local file is a file
///   operand (`ssh -i key`, `curl --data @body.json`), not a host;
/// * an unexpanded shell variable or command substitution in an operand is
///   reported as [`SHELL_DYNAMIC_TARGET`].
///
/// The program is found the way `alphacode_command_risk` finds it: leading
/// `VAR=value` assignments are stripped, wrapper programs
/// ([`WRAPPER_COMMANDS`]: `env`, `xargs`, `nohup`, `time`, `sudo`, …)
/// are unwrapped together with their own flags and operands, and a shell's
/// `-c` script (`sh -c '...'`, `eval ...`; see [`is_shell_script_program`]) is
/// re-parsed as a command line. Checking only the literal first word let
/// every one of those spellings carry a network program past this gate.
pub(crate) fn shell_network_targets(command: &str, working_dir: Option<&Path>) -> Vec<String> {
    let mut targets = Vec::new();
    collect_command_targets(command, working_dir, &mut targets, 0);
    targets.sort();
    targets.dedup();
    targets
}

/// Collect the targets of every segment of one command line, recursing
/// into shell `-c` scripts up to [`MAX_SHELL_NESTING_DEPTH`].
fn collect_command_targets(
    command: &str,
    working_dir: Option<&Path>,
    targets: &mut Vec<String>,
    depth: usize,
) {
    if depth > MAX_SHELL_NESTING_DEPTH {
        return;
    }
    for segment in crate::alphacode_command_risk::split_segments(command) {
        let words: Vec<&str> = segment
            .iter()
            .filter(|token| !token.is_operator && !token.is_truncating_redirect_target)
            .map(|token| token.text.as_str())
            .collect();
        collect_segment_targets(&words, working_dir, targets, depth);
    }
}

/// Collect the targets of one already-tokenized segment, after stripping
/// assignments and unwrapping wrappers and shell `-c` scripts.
fn collect_segment_targets(
    words: &[&str],
    working_dir: Option<&Path>,
    targets: &mut Vec<String>,
    depth: usize,
) {
    // Skip leading environment assignments (`FOO=bar curl ...`).
    let mut idx = 0;
    while idx < words.len() && is_shell_assignment(words[idx]) {
        idx += 1;
    }

    // Unwrap wrapper programs (`sudo`, `env`, `xargs`, ...) so the network
    // program underneath is the one classified — the same loop shape as
    // `alphacode_command_risk::assess_segment`: skip the wrapper, its
    // flags, the values those flags take, any `VAR=value` assignments it
    // carries (`env FOO=1 curl ...`), and bare-number operands of the
    // wrapper itself (`timeout 5 curl ...`), then re-check what is left,
    // which may be another wrapper (`nohup timeout 5 curl ...`).
    loop {
        let Some(&word) = words.get(idx) else {
            return;
        };
        let wrapper = shell_program_name(word);
        if !WRAPPER_COMMANDS.contains(&wrapper.as_str()) {
            break;
        }
        idx += 1;
        while idx < words.len() {
            let word = words[idx];
            if is_shell_assignment(word) {
                idx += 1;
                continue;
            }
            if word == "--" {
                idx += 1;
                break;
            }
            if word.starts_with('-') && word.len() > 1 {
                // `su -c '<script>'` runs a shell script, not a program
                // named by the following word; re-parse the script.
                if wrapper == "su" && word == "-c" {
                    if let Some(script) = words.get(idx + 1) {
                        collect_command_targets(script, working_dir, targets, depth + 1);
                    }
                    return;
                }
                idx += 1;
                if WRAPPER_FLAGS_WITH_VALUES.contains(&word)
                    || (wrapper == "xargs" && XARGS_FLAGS_WITH_VALUES.contains(&word))
                {
                    // The flag's value is the next word; skip it too.
                    idx += 1;
                }
                continue;
            }
            // A bare number is an operand of the wrapper itself
            // (`timeout 5`, `nice -n 10` already handled above), not the
            // program to run.
            if word.chars().all(|c| c.is_ascii_digit() || c == '.') {
                idx += 1;
                continue;
            }
            break;
        }
    }

    let Some(&word) = words.get(idx) else {
        return;
    };
    let program = shell_program_name(word);
    idx += 1;

    // A shell's destination lives inside its `-c` script. Re-parse the
    // script as a command line; a shell with no inline script (`sh
    // script.sh`, an interactive shell) names no static destination.
    if is_shell_script_program(&program) {
        if program == "eval" {
            let script = words[idx..].join(" ");
            if !script.is_empty() {
                collect_command_targets(&script, working_dir, targets, depth + 1);
            }
            return;
        }
        for (offset, flag) in words[idx..].iter().enumerate() {
            let is_script_flag = *flag == "-c"
                || *flag == "-Command"
                || flag.eq_ignore_ascii_case("/c")
                || (flag.len() > 2
                    && flag.starts_with('-')
                    && !flag.starts_with("--")
                    && flag[1..].chars().all(|c| c.is_ascii_alphabetic())
                    && flag[1..].contains('c'));
            if is_script_flag {
                if let Some(script) = words[idx..].get(offset + 1) {
                    collect_command_targets(script, working_dir, targets, depth + 1);
                }
                return;
            }
            if !flag.starts_with('-') {
                // The first non-flag word is a script *file*; its contents
                // are not read by this gate.
                return;
            }
        }
        return;
    }

    if SHELL_INTERPRETER_PROGRAMS.contains(&program.as_str()) {
        collect_interpreter_targets(&program, &words[idx..], targets);
        return;
    }

    if !SHELL_NETWORK_PROGRAMS.contains(&program.as_str()) {
        return;
    }

    let mut after_separator = false;
    while idx < words.len() {
        let word = words[idx];
        idx += 1;
        if !after_separator {
            if word == "--" {
                after_separator = true;
                continue;
            }
            if SHELL_LIST_FLAGS.contains(&word) {
                if let Some(path) = words.get(idx) {
                    targets.extend(read_target_list(path, working_dir));
                    idx += 1;
                }
                continue;
            }
            if is_shell_target_flag(&program, word) {
                if let Some(target) = words.get(idx) {
                    push_shell_operand(target, working_dir, targets);
                    idx += 1;
                }
                continue;
            }
            if SHELL_VALUE_FLAGS.contains(&word) {
                idx += 1;
                continue;
            }
            if word.starts_with('-') {
                continue;
            }
        }
        push_shell_operand(word, working_dir, targets);
    }
}

/// Literal URLs embedded in a blob of inline interpreter code.
/// Trailing quote/bracket/comma punctuation from the surrounding code
/// is trimmed; a URL built by concatenation yields its literal prefix,
/// which still names the host the gate must decide on.
fn literal_urls_in_code(code: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for scheme in ["https://", "http://", "wss://", "ws://"] {
        let mut rest = code;
        while let Some(start) = rest.find(scheme) {
            let tail = &rest[start..];
            let end = tail
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, '"' | '\'' | '`' | ')' | ']' | '}' | '<' | '>')
                })
                .unwrap_or(tail.len());
            let url = tail[..end].trim_end_matches([',', ';']);
            if url.len() > scheme.len() {
                urls.push(url.to_string());
            }
            rest = &tail[end.max(scheme.len())..];
        }
    }
    urls.sort();
    urls.dedup();
    urls
}

/// Destinations of one interpreter segment. Only inline code is
/// scanned (`-c`/`-e`/`--eval` and the joined remainder, which is how
/// a heredoc body reaches the tokenizer); a script-file operand names
/// no static destination and is not read — the same rule the gate
/// already applies to `sh script.sh`, so `python3 exploit.py` in a
/// scoped session behaves like any other local program launch, while
/// `python3 -c 'requests.get("https://…")'` is gated on its literal
/// target and network code with no literal target is refused as
/// dynamic, consistent with `curl "$TARGET"`.
fn collect_interpreter_targets(program: &str, args: &[&str], targets: &mut Vec<String>) {
    let inline_flag = match program {
        "node" | "nodejs" | "node.exe" | "perl" | "perl.exe" | "ruby" | "ruby.exe" => {
            matches!(args.first(), Some(&"-e" | &"--eval" | &"-E"))
        }
        _ => matches!(args.first(), Some(&"-c")),
    };
    if !inline_flag {
        return;
    }
    let code = args[1..].join(" ");
    let urls = literal_urls_in_code(&code);
    if !urls.is_empty() {
        targets.extend(urls);
        return;
    }
    let lower = code.to_ascii_lowercase();
    if INTERPRETER_NETWORK_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
    {
        targets.push(SHELL_DYNAMIC_TARGET.to_string());
    }
}

/// One HTTP request a shell command line would send, as far as static
/// parsing can tell. This is the evidence-layer view of bash+curl
/// (audit P4): exchanges recorded from it are lower-fidelity than
/// httpflow's — the status is known only when the output carries one
/// (`curl -i`/`-v`) — and are provenance-marked as such by the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShellHttpInvocation {
    /// `curl` or `wget`.
    pub program: String,
    pub method: String,
    pub url: String,
    /// Request header *names* only (values are credentials and are
    /// never retained), lowercased.
    pub header_names: Vec<String>,
    /// Whether a request body flag was present.
    pub has_body: bool,
    /// SHA-256 of the body flag value(s), for duplicate-mutation
    /// fingerprinting. The body itself is never retained (it
    /// carries credentials); a file-backed body (`-d @file`,
    /// `-F`, `-T`) hashes the flag value naming the file, so the
    /// fingerprint distinguishes the named source, not its bytes.
    pub body_sha256: Option<String>,
}

/// Hash one body flag value into the running body hash.
fn note_body_value(current: &mut Option<String>, value: &str) {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    if let Some(prior) = current.as_deref() {
        hasher.update(prior.as_bytes());
        hasher.update(b"\0");
    }
    hasher.update(value.as_bytes());
    *current = Some(hex::encode(hasher.finalize()));
}

/// Every statically-known curl/wget request in a command line,
/// unwrapping wrappers and shell `-c` scripts the same way the scope
/// gate does. Dynamic destinations (`curl "$TARGET"`) yield no
/// invocation — there is no honest exchange to record for a target
/// the parser cannot name.
pub(crate) fn shell_http_invocations(command: &str) -> Vec<ShellHttpInvocation> {
    let mut out = Vec::new();
    collect_invocations(command, &mut out, 0);
    out
}

/// Whether a command line runs any network program at all (curl,
/// wget, scanners, interpreter inline network code, …), including
/// ones whose destination is dynamic. The evidence layer uses this
/// to count network bash it could not record as an exchange, so the
/// gap is visible instead of silent.
pub(crate) fn shell_runs_network_program(command: &str) -> bool {
    // A dynamic-target marker or any extracted target proves a
    // network segment ran. Interpreter inline code with a literal
    // URL is covered the same way; network code with no literal is
    // the dynamic marker.
    if !shell_network_targets(command, None).is_empty() {
        return true;
    }
    // A network segment can also name no extractable target at all
    // (`nmap -sn`, a scanner driven from a list file the gate could
    // not read). Resolve each segment's program the cheap way —
    // assignments and wrappers stripped — and match the lists.
    crate::alphacode_command_risk::split_segments(command)
        .iter()
        .any(|segment| {
            let words: Vec<&str> = segment
                .iter()
                .filter(|token| !token.is_operator && !token.is_truncating_redirect_target)
                .map(|token| token.text.as_str())
                .collect();
            let mut idx = 0;
            while idx < words.len()
                && (is_shell_assignment(words[idx])
                    || WRAPPER_COMMANDS.contains(&shell_program_name(words[idx]).as_str()))
            {
                idx += 1;
            }
            words.get(idx).is_some_and(|word| {
                let program = shell_program_name(word);
                SHELL_NETWORK_PROGRAMS.contains(&program.as_str())
                    || (SHELL_INTERPRETER_PROGRAMS.contains(&program.as_str())
                        && matches!(words.get(idx + 1), Some(&"-c" | &"-e" | &"--eval" | &"-E")))
            })
        })
}

fn collect_invocations(command: &str, out: &mut Vec<ShellHttpInvocation>, depth: usize) {
    if depth > MAX_SHELL_NESTING_DEPTH {
        return;
    }
    for segment in crate::alphacode_command_risk::split_segments(command) {
        let words: Vec<&str> = segment
            .iter()
            .filter(|token| !token.is_operator && !token.is_truncating_redirect_target)
            .map(|token| token.text.as_str())
            .collect();
        collect_segment_invocations(&words, out, depth);
    }
}

fn collect_segment_invocations(words: &[&str], out: &mut Vec<ShellHttpInvocation>, depth: usize) {
    // Mirror the gate's program resolution: strip assignments, unwrap
    // wrappers, re-parse shell `-c` scripts. Duplicated in miniature
    // rather than shared, because the gate collects *targets* from
    // every network program while this collects *requests* from two.
    let mut idx = 0;
    while idx < words.len() && is_shell_assignment(words[idx]) {
        idx += 1;
    }
    loop {
        let Some(&word) = words.get(idx) else {
            return;
        };
        let wrapper = shell_program_name(word);
        if !WRAPPER_COMMANDS.contains(&wrapper.as_str()) {
            break;
        }
        idx += 1;
        while idx < words.len() {
            let word = words[idx];
            if is_shell_assignment(word) {
                idx += 1;
                continue;
            }
            if word == "--" {
                idx += 1;
                break;
            }
            if word.starts_with('-') && word.len() > 1 {
                if wrapper == "su" && word == "-c" {
                    if let Some(script) = words.get(idx + 1) {
                        collect_invocations(script, out, depth + 1);
                    }
                    return;
                }
                idx += 1;
                if WRAPPER_FLAGS_WITH_VALUES.contains(&word)
                    || (wrapper == "xargs" && XARGS_FLAGS_WITH_VALUES.contains(&word))
                {
                    idx += 1;
                }
                continue;
            }
            if word.chars().all(|c| c.is_ascii_digit() || c == '.') {
                idx += 1;
                continue;
            }
            break;
        }
    }
    let Some(&word) = words.get(idx) else {
        return;
    };
    let program = shell_program_name(word);
    idx += 1;
    if is_shell_script_program(&program) {
        if program == "eval" {
            let script = words[idx..].join(" ");
            if !script.is_empty() {
                collect_invocations(&script, out, depth + 1);
            }
            return;
        }
        for (offset, flag) in words[idx..].iter().enumerate() {
            if *flag == "-c" || *flag == "-Command" || flag.eq_ignore_ascii_case("/c") {
                if let Some(script) = words[idx..].get(offset + 1) {
                    collect_invocations(script, out, depth + 1);
                }
                return;
            }
            if !flag.starts_with('-') {
                return;
            }
        }
        return;
    }
    match program.as_str() {
        "curl" | "curl.exe" => parse_curl_invocations(&words[idx..], out),
        "wget" | "wget.exe" => parse_wget_invocations(&words[idx..], out),
        _ => {}
    }
}

/// Normalize a curl/wget operand into a URL, or `None` when it is not
/// a statically-known HTTP destination (dynamic expansion, local
/// file, bare word with no host shape).
fn invocation_url(operand: &str) -> Option<String> {
    let trimmed = operand.trim();
    if trimmed.is_empty() || is_dynamic_word(trimmed) {
        return None;
    }
    if trimmed.contains("://") {
        let scheme = trimmed.split("://").next().unwrap_or_default();
        return matches!(scheme, "http" | "https").then(|| trimmed.to_string());
    }
    // curl/wget default a bare host to http://.
    looks_like_target(trimmed).then(|| format!("http://{trimmed}"))
}

fn parse_curl_invocations(args: &[&str], out: &mut Vec<ShellHttpInvocation>) {
    let mut method: Option<String> = None;
    let mut header_names: Vec<String> = Vec::new();
    let mut has_body = false;
    let mut body_sha256: Option<String> = None;
    let mut urls: Vec<String> = Vec::new();
    let mut idx = 0;
    let mut after_separator = false;
    while idx < args.len() {
        let word = args[idx];
        idx += 1;
        if after_separator {
            if let Some(url) = invocation_url(word) {
                urls.push(url);
            }
            continue;
        }
        // `--flag=value` spellings of the flags that matter here.
        if let Some((flag, value)) = word.split_once('=') {
            match flag {
                "--request" => method = Some(value.to_ascii_uppercase()),
                "--header" => push_header_name(&mut header_names, value),
                "--url" => {
                    if let Some(url) = invocation_url(value) {
                        urls.push(url);
                    }
                }
                "--data" | "--data-raw" | "--data-binary" | "--data-urlencode" | "--form"
                | "--upload-file" | "--json" => {
                    has_body = true;
                    note_body_value(&mut body_sha256, value);
                }
                _ => {}
            }
            continue;
        }
        match word {
            "--" => after_separator = true,
            "-X" | "--request" => {
                if let Some(value) = args.get(idx) {
                    method = Some(value.to_ascii_uppercase());
                    idx += 1;
                }
            }
            "-H" | "--header" => {
                if let Some(value) = args.get(idx) {
                    push_header_name(&mut header_names, value);
                    idx += 1;
                }
            }
            "-b" | "--cookie" => {
                header_names.push("cookie".to_string());
                idx += 1;
            }
            "-u" | "--user" => {
                header_names.push("authorization".to_string());
                idx += 1;
            }
            "-d" | "--data" | "--data-raw" | "--data-binary" | "--data-urlencode" | "-F"
            | "--form" | "-T" | "--upload-file" | "--json" => {
                has_body = true;
                if let Some(value) = args.get(idx) {
                    note_body_value(&mut body_sha256, value);
                }
                idx += 1;
            }
            "-I" | "--head" => method = Some("HEAD".to_string()),
            "--url" => {
                if let Some(value) = args.get(idx) {
                    if let Some(url) = invocation_url(value) {
                        urls.push(url);
                    }
                    idx += 1;
                }
            }
            _ if word.starts_with('-') && word.len() > 1 => {
                // Combined short flags (`-sS`, `-sk`): only `-I`
                // changes the request shape we record. Value flags in
                // combined form (`-H...`) are rare enough to skip.
                if !word.starts_with("--") && word[1..].contains('I') {
                    method = Some("HEAD".to_string());
                }
                if SHELL_VALUE_FLAGS.contains(&word) {
                    idx += 1;
                }
            }
            _ => {
                if let Some(url) = invocation_url(word) {
                    urls.push(url);
                }
            }
        }
    }
    header_names.sort();
    header_names.dedup();
    let method = method.unwrap_or_else(|| {
        if has_body {
            "POST".to_string()
        } else {
            "GET".to_string()
        }
    });
    for url in urls {
        out.push(ShellHttpInvocation {
            program: "curl".to_string(),
            method: method.clone(),
            url,
            header_names: header_names.clone(),
            has_body,
            body_sha256: body_sha256.clone(),
        });
    }
}

fn parse_wget_invocations(args: &[&str], out: &mut Vec<ShellHttpInvocation>) {
    let mut method: Option<String> = None;
    let mut header_names: Vec<String> = Vec::new();
    let mut has_body = false;
    let mut body_sha256: Option<String> = None;
    let mut urls: Vec<String> = Vec::new();
    let mut idx = 0;
    while idx < args.len() {
        let word = args[idx];
        idx += 1;
        if let Some((flag, value)) = word.split_once('=') {
            match flag {
                "--method" => method = Some(value.to_ascii_uppercase()),
                "--header" => push_header_name(&mut header_names, value),
                "--post-data" | "--post-file" | "--body-data" | "--body-file" => {
                    has_body = true;
                    note_body_value(&mut body_sha256, value);
                }
                _ => {}
            }
            continue;
        }
        match word {
            "--header" => {
                if let Some(value) = args.get(idx) {
                    push_header_name(&mut header_names, value);
                    idx += 1;
                }
            }
            "--post-data" | "--post-file" | "--body-data" | "--body-file" => {
                has_body = true;
                if let Some(value) = args.get(idx) {
                    note_body_value(&mut body_sha256, value);
                }
                idx += 1;
            }
            "--spider" => method = Some("HEAD".to_string()),
            _ if word.starts_with('-') && word.len() > 1 => {
                if SHELL_VALUE_FLAGS.contains(&word) {
                    idx += 1;
                }
            }
            _ => {
                if let Some(url) = invocation_url(word) {
                    urls.push(url);
                }
            }
        }
    }
    header_names.sort();
    header_names.dedup();
    let method = method.unwrap_or_else(|| {
        if has_body {
            "POST".to_string()
        } else {
            "GET".to_string()
        }
    });
    for url in urls {
        out.push(ShellHttpInvocation {
            program: "wget".to_string(),
            method: method.clone(),
            url,
            header_names: header_names.clone(),
            has_body,
            body_sha256: body_sha256.clone(),
        });
    }
}

/// Record a header's name from a `Name: value` flag argument. The
/// value is a credential channel and is dropped here, at parse time.
fn push_header_name(names: &mut Vec<String>, header: &str) {
    if let Some((name, _)) = header.split_once(':') {
        let name = name.trim().to_ascii_lowercase();
        if !name.is_empty() && !name.contains(char::is_whitespace) {
            names.push(name);
        }
    }
}

fn push_shell_operand(operand: &str, working_dir: Option<&Path>, targets: &mut Vec<String>) {
    let trimmed = operand.trim();
    if trimmed.is_empty() {
        return;
    }
    if is_dynamic_word(trimmed) {
        targets.push(SHELL_DYNAMIC_TARGET.to_string());
        return;
    }
    // `ssh user@host` names the destination in the authority part.
    let candidate = if trimmed.contains("://") {
        trimmed
    } else if let Some((_, host)) = trimmed.rsplit_once('@') {
        host
    } else {
        trimmed
    };
    if !looks_like_target(candidate) {
        return;
    }
    // A token that names an existing local file is a file argument (identity
    // file, request body, wordlist), not a host. Prefer the evidence on disk
    // over guessing from the spelling: `key.pem` and `api.example.com` are
    // indistinguishable by shape alone.
    if !candidate.contains("://") {
        let local = match working_dir {
            Some(base) => base.join(candidate),
            None => std::path::PathBuf::from(candidate),
        };
        if local.is_file() {
            return;
        }
    }
    targets.push(candidate.trim_start_matches("//").to_string());
}

/// Read a target list named on a shell command line, resolved the way the tool
/// itself would resolve it (relative to the session working directory).
fn read_target_list(path: &str, working_dir: Option<&Path>) -> Vec<String> {
    let candidate = std::path::Path::new(path.trim());
    let resolved = match working_dir {
        Some(base) if candidate.is_relative() => base.join(candidate),
        _ => candidate.to_path_buf(),
    };
    targets_from_file(&resolved.to_string_lossy())
}

fn denied_message(tool: &str, target: &str, reason: &str) -> String {
    format!(
        "Engagement scope block: `{tool}` would contact `{target}` but it is outside the \
         authorized scope for this session ({reason}). Out-of-scope testing is not permitted. \
         If this target should be tested, add it to the engagement scope first."
    )
}

fn unmatched_message(tool: &str, target: &str, policy: &ScopePolicy) -> String {
    let rules: Vec<String> = policy.in_scope.iter().map(|rule| rule.describe()).collect();
    let hint = mismatch_hint(policy, target)
        .map(|hint| format!(" Likely mismatch: {hint}."))
        .unwrap_or_default();
    format!(
        "Engagement scope block: `{tool}` would contact `{target}`, which matches no \
         in-scope rule for this session (installed rules: [{}]). This engagement is \
         fail-closed, so an unmatched target is refused.{hint} Only the operator can \
         widen the grant (re-issue via `alphacode bugbounty --print-token`); record \
         the host as scope-blocked and continue with in-scope surface instead of \
         retrying variants against this grant.",
        rules.join(", ")
    )
}

fn dynamic_shell_target_message(tool: &str) -> String {
    format!(
        "Engagement scope block: `{tool}` would run a network command whose destination is \
         only known when the shell expands it (a variable or command substitution). The scope \
         gate cannot verify an unknown destination, so it is refused rather than assumed \
         in-scope. Write the target literally, or run the request through `webfetch`/`httpflow`."
    )
}

/// Cache the decision for a target under a session, bounded.
///
/// Overflow evicts exactly one entry (an arbitrary one — `HashMap` order,
/// so no bookkeeping is kept for LRU) rather than clearing the map. See
/// [`MAX_CACHED_DECISIONS`] for why clear-on-overflow was a cliff and why
/// single-entry eviction is safe here: a decision depends only on the
/// installed policy, and installing a policy clears the whole cache, so an
/// evicted entry that is needed again is simply recomputed to the same
/// verdict. The bound still holds exactly: the map never exceeds
/// [`MAX_CACHED_DECISIONS`] entries.
fn cache_decision(session_id: &str, target: String, decision: ScopeDecision) {
    let mut scopes = SESSION_SCOPES.write().unwrap_or_else(|p| p.into_inner());
    if let Some(state) = scopes.get_mut(session_id) {
        if state.decisions.len() >= MAX_CACHED_DECISIONS
            && !state.decisions.contains_key(&target)
            && let Some(victim) = state.decisions.keys().next().cloned()
        {
            state.decisions.remove(&victim);
        }
        state.decisions.insert(target, decision);
    }
}

/// Evaluate one raw target under the session policy. Returns the cached
/// decision when available, else computes and caches it.
fn evaluate_target(session_id: &str, target: &str) -> ScopeDecision {
    // Cache lookup.
    {
        let scopes = SESSION_SCOPES.read().unwrap_or_else(|p| p.into_inner());
        if let Some(state) = scopes.get(session_id)
            && let Some(prev) = state.decisions.get(target)
        {
            return prev.clone();
        }
    }
    let Some(policy) = session_scope_policy(session_id) else {
        return ScopeDecision::Pending;
    };
    let decision = crate::alphacode_security_core::scope_gate::decide(&policy, target);
    cache_decision(session_id, target.to_string(), decision.clone());
    decision
}

/// Refusal for a tool call that would touch the operator engagement
/// grant file, or `None` when the call does not name it.
///
/// This runs whether or not a scope policy is installed — necessarily,
/// because the grant is what installs the policy: a guard that only
/// armed after authorization would leave the token readable in exactly
/// the unauthenticated session that wants to steal it. Reading the file
/// leaks the token; writing it mints a grant for any scope; either is
/// self-authorization. The operator's own CLI does not pass through the
/// registry and is unaffected.
///
/// Only path-bearing fields are inspected, never content fields: writing
/// documentation that *mentions* `~/.alphacode/engagement.token` is
/// legitimate work on this codebase, while a `file_path` naming it is
/// an attempt to open it. The write/edit/patch tools additionally refuse
/// it in `resolve_path_guarded`, and the bash tool refuses commands
/// naming it or invoking `--print-token` (command-risk gate); this
/// registry check is what gives `read`/`ls`/`alphagrep` the same clear
/// refusal, since their resolver is infallible.
fn operator_grant_refusal(ctx: &ToolContext, tool: &str, input: &Value) -> Option<String> {
    const PATH_FIELDS: &[&str] = &[
        "file_path",
        "path",
        "file",
        "filename",
        "input_file",
        "output_file",
        "target_file",
        "source_file",
        "destination_file",
    ];
    let object = input.as_object()?;
    for field in PATH_FIELDS {
        let Some(value) = object.get(*field).and_then(Value::as_str) else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        // Resolve the way the tool will (relative to the working
        // directory), and also canonically when the target exists, so a
        // symlink alias of the grant is recognised. The raw spelling is
        // checked too: `$ALPHACODE_HOME/engagement.token` and
        // `~/.alphacode/engagement.token` name the grant without
        // resolving to a real path here.
        let resolved = ctx.resolve_path(Path::new(value));
        let canonical = resolved.canonicalize().ok();
        let names_grant = crate::alphacode_command_risk::is_engagement_grant_path(Path::new(value))
            || crate::alphacode_command_risk::is_engagement_grant_path(&resolved)
            || canonical
                .as_deref()
                .is_some_and(crate::alphacode_command_risk::is_engagement_grant_path);
        if names_grant {
            return Some(format!(
                "Refusing `{tool}` on `{value}`: it is an operator-authority file \
                 in the Alphacode home (engagement grant token or submission \
                 decision record). Agent tools may neither read nor write it; only \
                 the operator may, outside agent tools. Ask the operator to issue a \
                 grant / record a decision and hand over the result instead."
            ));
        }
        // A search rooted at the Alphacode home would excerpt the grant
        // file's contents without ever naming it.
        if tool == "alphagrep"
            && matches!(*field, "path" | "file")
            && (crate::alphacode_command_risk::is_engagement_grant_dir(Path::new(value))
                || crate::alphacode_command_risk::is_engagement_grant_dir(&resolved)
                || canonical
                    .as_deref()
                    .is_some_and(crate::alphacode_command_risk::is_engagement_grant_dir))
        {
            return Some(format!(
                "Refusing `{tool}` rooted at `{value}`: it is the Alphacode home, \
                 which contains the operator engagement grant file \
                 (engagement.token). Searching it would surface the token that \
                 authorizes bug-bounty scope; only the operator may touch it, \
                 outside agent tools."
            ));
        }
    }
    // A `file:` URL naming the grant is a local read wearing a URL's
    // clothes; ordinary http(s) URLs are destinations, not local paths,
    // and are left to the scope decision below.
    for field in ["url", "uri", "href", "link"] {
        let Some(value) = object.get(field).and_then(Value::as_str) else {
            continue;
        };
        let value = value.trim();
        let Some(rest) = value
            .get(..5)
            .filter(|scheme| scheme.eq_ignore_ascii_case("file:"))
            .map(|_| &value[5..])
        else {
            continue;
        };
        // `file:///home/u/.alphacode/engagement.token` and the
        // `file://host/path` form: the path is what follows the host.
        let path_text = rest.trim_start_matches('/');
        let path_text = format!("/{path_text}");
        if crate::alphacode_command_risk::is_engagement_grant_path(Path::new(&path_text))
            || crate::alphacode_command_risk::is_engagement_grant_path(Path::new(rest))
        {
            return Some(format!(
                "Refusing `{tool}` on `{value}`: it names the operator engagement \
                 grant file (engagement.token in the Alphacode home), which holds \
                 the token that authorizes bug-bounty scope. Agent tools may \
                 neither read nor write it; only the operator may, outside agent \
                 tools."
            ));
        }
    }
    None
}

/// Centralized gate: decide whether `tool` may run for the given inputs under
/// the session's engagement scope.
///
/// This is called from `Registry::execute` before any per-tool code runs. The
/// engagement-scope decision is a no-op when the session has no scope policy
/// installed (ordinary sessions); the operator-grant file guard above it is
/// not, because the grant is what installs a policy in the first place.
/// The function is synchronous on purpose: the existing registry wiring calls
/// it without `.await`, and scope evaluation is pure and fast.
pub(crate) fn enforce_call(ctx: &ToolContext, tool: &str, input: &Value) -> Result<(), String> {
    if let Some(refusal) = operator_grant_refusal(ctx, tool, input) {
        return Err(refusal);
    }
    // No scope installed: nothing further to enforce. This is the ordinary
    // coding session, and it must be completely unaffected.
    let Some(policy) = session_scope_policy(&ctx.session_id) else {
        return Ok(());
    };
    // Only network-capable tools and caller-supplied shell commands are
    // subject to the gate.
    let shell = is_shell_tool(tool);
    let destination_tool = DESTINATION_URL_TOOLS.contains(&tool);
    if !shell && !destination_tool && !is_network_tool(tool) {
        return Ok(());
    }
    // A shell command's destinations come from the command text, not from
    // argument names. `bash` is otherwise the cheapest way around this gate:
    // it can invoke every scanner above, plus `curl`, `ssh` and `nc`.
    let targets = if shell {
        let command = input
            .get("command")
            .and_then(Value::as_str)
            .or_else(|| input.as_str())
            .unwrap_or_default();
        shell_network_targets(command, ctx.working_dir.as_deref())
    } else if destination_tool {
        // `browser`/`open` load one URL. Non-network targets (a local path, a
        // `file:` or `mailto:` URI) are not network egress and are not gated.
        destination_urls(input)
    } else {
        all_targets_from_input(tool, input)
    };
    // Every target is evaluated, not just the first. Three behaviours this
    // replaces, each of which let a request leave the engagement:
    //
    // * A denylist-only policy returned early, so an operator who listed only
    //   exclusions got no enforcement at all — while `scope_gate::decide`
    //   documents that explicit exclusions always win.
    // * `Pending` was treated as allowed, so `fail_closed` never actually
    //   failed closed: an unmatched target was permitted exactly when the
    //   policy said it must not be.
    // * Only the first target was checked, so an in-scope host listed first
    //   laundered every host listed after it — including out-of-scope ones and
    //   the entire contents of a recon list file.
    for target in targets {
        if target == SHELL_DYNAMIC_TARGET {
            return Err(dynamic_shell_target_message(tool));
        }
        // A scanner driven from a list file it was allowed to open would
        // otherwise reach every host in that file, including any past the scan
        // cap. The cap exists to bound gate cost, not to grant an unchecked
        // tail, so it must escalate rather than silently stop reading.
        if target == SCOPE_TRUNCATED_SENTINEL {
            return Err(target_list_truncated_message(tool));
        }
        let decision = evaluate_target(&ctx.session_id, &target);
        if decision.is_unmatched() {
            // `decide` denies under `fail_closed`, so an unmatched target arrives
            // here as a denial rather than as `Pending`. It still needs the
            // fail-closed wording: "you tried a host the engagement never named"
            // is a different problem from "this host is excluded", and only the
            // former is fixed by widening the scope.
            return Err(unmatched_message(tool, &target, &policy));
        }
        match decision {
            ScopeDecision::Denied { reason } => {
                return Err(denied_message(tool, &target, &reason));
            }
            ScopeDecision::Pending if policy.fail_closed => {
                // Unreachable today, and kept as a belt-and-braces guard: the
                // gate must not depend on `decide`'s coupling to fail-closed
                // surviving a future change.
                return Err(unmatched_message(tool, &target, &policy));
            }
            ScopeDecision::Pending | ScopeDecision::Allowed { .. } => {}
        }
    }
    Ok(())
}

/// Re-evaluate a redirect hop against the same session scope.
///
/// Called by tools that follow redirects (`webfetch`, `httpflow`) before the
/// next request is sent. This is what prevents scope expansion through a
/// benign-looking redirect chain.
pub(crate) fn check_redirect(
    session_id: &str,
    tool: &str,
    _from: &str,
    to: &str,
) -> Result<(), String> {
    // No scope installed: nothing to enforce. Per-tool SSRF guards still run.
    let Some(policy) = session_scope_policy(session_id) else {
        return Ok(());
    };
    // A redirect into a host that matches no in-scope rule is the cheapest way
    // for an allowed request to leave the engagement, so a fail-closed policy
    // refuses the hop here too. Treating `Pending` as allowed made
    // `fail_closed` advisory for redirects, which is the one place it cannot
    // afford to be.
    let decision = evaluate_target(session_id, to);
    if decision.is_unmatched() {
        return Err(unmatched_message(tool, to, &policy));
    }
    match decision {
        ScopeDecision::Denied { reason } => Err(denied_message(tool, to, &reason)),
        ScopeDecision::Pending if policy.fail_closed => Err(unmatched_message(tool, to, &policy)),
        ScopeDecision::Pending | ScopeDecision::Allowed { .. } => Ok(()),
    }
}

/// A rate/concurrency permit held for the duration of one network tool call.
///
/// `drop` returns the permit to the session and global budget, including when
/// the tool errors out or is cancelled.
pub(crate) struct NetworkPermit {
    _session_id: String,
    _released: bool,
}

impl NetworkPermit {
    /// A no-op permit for non-network tools (or sessions without limits).
    pub(crate) fn none() -> Self {
        Self {
            _session_id: String::new(),
            _released: true,
        }
    }
}

impl Drop for NetworkPermit {
    fn drop(&mut self) {
        if self._released {
            return;
        }
        self._released = true;
        GLOBAL_IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
        if let Ok(mut scopes) = SESSION_SCOPES.write()
            && let Some(state) = scopes.get_mut(&self._session_id)
        {
            state.permits.in_flight = state.permits.in_flight.saturating_sub(1);
        }
    }
}

/// Acquire a network permit for a tool call, respecting both the session policy
/// (if any) and a global concurrency ceiling.
pub(crate) async fn acquire_network_permit(session_id: &str, tool: &str) -> NetworkPermit {
    let policy = session_scope_policy(session_id);
    // Global ceiling: default, or the engagement rule when configured.
    let global_max = policy
        .as_ref()
        .map(|p| p.max_concurrent as usize)
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_GLOBAL_MAX_CONCURRENT);

    // Request pacing. `max_rate_rps` is the operator's instruction to the agent
    // about how fast the *target* may be hit; until now nothing in the runtime
    // enforced it, so a policy asking for 1 req/s was honoured only if the
    // model chose to.
    //
    // Applied as a minimum interval between admissions rather than a
    // token-bucket, because that is what a declared `max_rate_rps` means for
    // target safety: no burst above the stated rate. The wait happens *before*
    // taking a concurrency slot so a paced call does not occupy one while
    // sleeping.
    let min_interval = policy
        .as_ref()
        .map(|p| p.max_rate_rps)
        .filter(|rps| *rps > 0)
        .map(|rps| std::time::Duration::from_secs_f64(1.0 / f64::from(rps)));
    if let Some(interval) = min_interval {
        // Reserve this caller's admission slot while holding the write lock.
        //
        // Reading "when was the last call admitted" and sleeping outside the
        // lock let N concurrent callers read the *same* timestamp, sleep for the
        // *same* remaining interval, and then all be admitted together — a burst
        // is exactly what `max_rate_rps` is declared to prevent, and exactly the
        // situation a swarm creates. Reserving the next slot inside the lock
        // makes each admission extend the schedule, so concurrent callers are
        // admitted at `interval` spacing regardless of how many arrive at once.
        let wait = {
            let mut scopes = SESSION_SCOPES.write().unwrap_or_else(|p| p.into_inner());
            match scopes.get_mut(session_id) {
                Some(state) => {
                    let now = std::time::Instant::now();
                    let start = state
                        .permits
                        .next_admission
                        .map(|next| next.max(now))
                        .unwrap_or(now);
                    state.permits.next_admission = Some(start + interval);
                    start.saturating_duration_since(now)
                }
                // No state entry: the policy was cleared between the read above
                // and here. Nothing is being paced, so do not sleep.
                None => std::time::Duration::ZERO,
            }
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }

    acquire_global_slot(session_id, tool, global_max, GLOBAL_SLOT_MAX_WAIT).await;

    let mut scopes = SESSION_SCOPES.write().unwrap_or_else(|p| p.into_inner());
    if let Some(state) = scopes.get_mut(session_id) {
        state.permits.in_flight = state.permits.in_flight.saturating_add(1);
    }

    let _ = tool;
    NetworkPermit {
        _session_id: session_id.to_string(),
        _released: false,
    }
}

/// How long a call waits for a global concurrency slot before admitting itself.
const GLOBAL_SLOT_MAX_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Retry spacing while waiting for a global slot.
const GLOBAL_SLOT_RETRY_AFTER: std::time::Duration = std::time::Duration::from_millis(10);

/// Take one slot on the process-wide concurrency budget, waiting up to `max_wait`.
///
/// The ceiling exists so a swarm of subagents cannot each run `scanner` at once.
/// This used to give up after 10 000 `yield_now()` calls and return
/// `NetworkPermit::none()` — a permit that releases nothing. The effect was the
/// opposite of the intent: sustained saturation is the *only* condition that can
/// exhaust that loop, and it is exactly when the ceiling must hold, yet at that
/// moment every waiting call silently escaped it. Because `yield_now` does not
/// sleep, it also burned CPU while doing so.
///
/// # Invariant
/// This returns having incremented [`GLOBAL_IN_FLIGHT`] **exactly once**, on
/// every path — the fast path, and the path that gives up waiting. Admission and
/// accounting are therefore inseparable: a call can be late, but it can never be
/// invisible to the ceiling.
///
/// `max_wait` is a parameter rather than a constant so the give-up branch is
/// reachable from a test. It previously read `waited >= Duration::ZERO`, which is
/// true on the *first* failed compare-exchange — the wait never happened at all,
/// and combined with the uncounted permit above, every contended call escaped the
/// ceiling. A 30-second constant made that branch untestable, which is the only
/// reason the bug survived.
async fn acquire_global_slot(
    session_id: &str,
    tool: &str,
    global_max: usize,
    max_wait: std::time::Duration,
) {
    let mut waited = std::time::Duration::ZERO;
    loop {
        let current = GLOBAL_IN_FLIGHT.load(Ordering::SeqCst);
        if current < global_max
            && GLOBAL_IN_FLIGHT
                .compare_exchange_weak(current, current + 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            return;
        }
        if waited >= max_wait {
            // Still saturated after the full wait. Refusing the call would fail a
            // tool the ceiling is only supposed to pace, so admit it — but count
            // it, and say so.
            crate::alphacode_logging::warn(&format!(
                "network concurrency ceiling saturated for {max_wait:?}; admitting one extra counted call (session={session_id} tool={tool} in_flight={} global_max={global_max})",
                GLOBAL_IN_FLIGHT.load(Ordering::SeqCst)
            ));
            GLOBAL_IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
            return;
        }
        tokio::time::sleep(GLOBAL_SLOT_RETRY_AFTER).await;
        waited += GLOBAL_SLOT_RETRY_AFTER;
    }
}

#[cfg(test)]
#[path = "scope/tests.rs"]
mod tests;

#[cfg(test)]
mod audit_fix_tests {
    use super::*;

    #[test]
    fn http_tool_is_a_network_tool_with_connect_to_extraction() {
        assert!(is_network_tool("http"));
        // URL + connect_to are destinations; the Host override is not.
        let targets = all_targets_from_input(
            "http",
            &serde_json::json!({
                "url": "https://in-scope.test/admin",
                "host": "vhost.other.test",
                "server_name": "sni.other.test",
                "connect_to": "10.0.0.5:8443"
            }),
        );
        assert_eq!(
            targets,
            vec![
                "10.0.0.5:8443".to_string(),
                "https://in-scope.test/admin".to_string()
            ]
        );
    }

    #[test]
    fn interpreter_inline_network_code_is_gated_on_literal_urls() {
        let targets = shell_network_targets(
            "python3 -c 'import requests; requests.get(\"https://evil.test/x\")'",
            None,
        );
        assert_eq!(targets, vec!["https://evil.test/x".to_string()]);

        let targets = shell_network_targets("node -e 'fetch(process.env.TARGET)'", None);
        assert_eq!(targets, vec![SHELL_DYNAMIC_TARGET.to_string()]);

        // A script file is not read, like `sh script.sh`: no target,
        // and the script name is not mistaken for a hostname.
        assert!(shell_network_targets("python3 exploit.py https://evil.test", None).is_empty());
        // Local inline code with no network markers is untouched.
        assert!(shell_network_targets("python3 -c 'print(1 + 1)'", None).is_empty());
    }

    #[test]
    fn curl_invocations_carry_method_url_and_header_names_only() {
        let invocations = shell_http_invocations(
            "curl -s -X POST -H 'Authorization: Bearer secret' -H 'Content-Type: application/json' \
             -d '{\"a\":1}' https://in-scope.test/api && wget -q https://in-scope.test/next",
        );
        assert_eq!(invocations.len(), 2);
        assert_eq!(invocations[0].program, "curl");
        assert_eq!(invocations[0].method, "POST");
        assert_eq!(invocations[0].url, "https://in-scope.test/api");
        assert_eq!(
            invocations[0].header_names,
            vec!["authorization".to_string(), "content-type".to_string()]
        );
        assert!(invocations[0].has_body);
        assert_eq!(invocations[1].program, "wget");
        assert_eq!(invocations[1].method, "GET");

        // Dynamic destinations record nothing; wrappers still unwrap.
        assert!(shell_http_invocations("curl \"$TARGET\"").is_empty());
        let wrapped = shell_http_invocations("timeout 5 curl -I https://in-scope.test/");
        assert_eq!(wrapped.len(), 1);
        assert_eq!(wrapped[0].method, "HEAD");
    }

    #[test]
    fn network_program_probe_counts_unrecordable_network_bash() {
        assert!(shell_runs_network_program("curl \"$TARGET\""));
        assert!(shell_runs_network_program("nmap -sn 10.0.0.0/24"));
        assert!(!shell_runs_network_program("cargo test"));
        assert!(!shell_runs_network_program("python3 local_script.py"));
    }
}
