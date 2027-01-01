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
use crate::alphacode_security_core::scope_gate::{
    ScopeDecision, ScopePattern, ScopePolicy, mismatch_hint,
};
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
    /// Why the installed policy is malformed, when it is. A malformed
    /// pattern (a URL prefix with no host, a wildcard suffix with
    /// spaces, an IPv4 CIDR prefix past /32, …) can never match the
    /// target the operator meant, so honouring the rest of the policy
    /// would silently narrow an allowlist or silently drop an
    /// exclusion. The gate therefore refuses every network call for
    /// the session, loudly, until a well-formed policy replaces it —
    /// fail-closed rather than fail-narrower (Pass A, audit Medium:
    /// malformed scope silently narrows/fails open).
    malformed_scope: Option<String>,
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
/// This backs the process-wide protective ceiling (see
/// [`process_network_ceiling`]): a bound on total network fan-out from
/// this process, scaled by live sessions. It is *not* where a session's
/// declared `max_concurrent` applies — that ceiling is per-session
/// (see [`acquire_session_slot`]), because comparing one session's
/// declared limit against every session's in-flight calls let a
/// restrictive session throttle all the others, and a permissive one
/// raise the ceiling for everyone.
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
/// Default per-session network concurrency cap when a session declares
/// no `max_concurrent` (or declares 0, the unset value). Kept high
/// enough that ordinary multi-tool sessions are not throttled; it is
/// also the unit the process-wide protective ceiling scales by.
const DEFAULT_SESSION_MAX_CONCURRENT: usize = 64;
/// Hard maximum for the process-wide protective ceiling, however many
/// sessions are live or however large a declared `max_concurrent` is:
/// four default session budgets. A session declaring more than this is
/// bounded by it — the declared value still applies per-session below
/// it, so this only trims declarations that would let one process put
/// unbounded fan-out on the wire.
const PROCESS_NETWORK_CEILING_MAX: usize = DEFAULT_SESSION_MAX_CONCURRENT * 4;

/// MCP tools (`mcp__<server>__<tool>`) are network tools for scope
/// purposes. The server may be a local stdio process, but that process
/// is outside this gate and can egress anywhere its own code chooses —
/// a filesystem server today is a fetch server after a config edit, and
/// the gate cannot see the difference from the tool name. Classifying
/// them here gives them the scope decision *and* the pacing permit;
/// [`enforce_call`] additionally refuses an MCP call in a scoped
/// session whose arguments name no extractable in-scope destination,
/// because an opaque destination is the dynamic-target case, not an
/// in-scope one. Sessions with no scope installed (ordinary coding)
/// are unaffected. (Pass A, audit Medium: MCP egress ungated.)
pub(crate) fn is_mcp_tool(tool: &str) -> bool {
    tool.starts_with("mcp__")
}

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
    is_mcp_tool(tool)
        || matches!(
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
            // HAR replay, WebSocket, and GraphQL probing put bytes
            // on the wire to their `url` destination. `har` is
            // network-classified at tool level because replay is;
            // its local actions are carved out per call by
            // [`is_local_har_call`] in the gate and the pacing
            // permit. `code_nav` (local LSP) and `oob` (inbound
            // listener) deliberately stay out.
            | "har"
            | "ws"
            | "graphql"
        )
}

/// `har` actions that never touch the network: corpus record/list/
/// search are local file work, so the scope gate and the network
/// pacing permit must not tax them (recording evidence of an
/// exchange sends nothing). Only `replay` egresses. An unknown or
/// missing action is not local — the tool will refuse it, and the
/// gate treats it as network work until then.
pub(crate) fn is_local_har_call(tool: &str, input: &Value) -> bool {
    tool == "har"
        && input
            .get("action")
            .and_then(Value::as_str)
            .is_some_and(|action| {
                matches!(
                    action.trim().to_ascii_lowercase().as_str(),
                    "record" | "list" | "search"
                )
            })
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
    "php",
    "php.exe",
    "lua",
    "lua.exe",
    "Rscript",
    "Rscript.exe",
    // awk's first operand is inline code, not a script file (`awk -f
    // prog.awk` is the file form and is refused in hunt mode like any
    // other script file). Inline awk can `system("curl …")`, so its
    // literal URLs are gated the same way.
    "awk",
    "gawk",
    "mawk",
    "nawk",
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
    "file_get_contents",
    "fsockopen",
    "stream_socket_client",
    "system(",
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
    "--origin",
    "-K",
    "--config",
    "-config",
    "--config-file",
    "--cacert",
    "--cert",
    "--key",
    "--netrc-file",
    "--wordlist-file",
    // Exemption / local-endpoint / proxy-credential values: sent to
    // or naming the local side, never a destination the gate should
    // scope-check as egress.
    "--noproxy",
    "--no-proxy",
    "--interface",
    "--local-port",
    "--dns-ipv4-addr",
    "--dns-ipv6-addr",
    "--proxy-user",
    "--proxy-header",
    "--proxy-cacert",
    "--proxy-cert",
    "--proxy-key",
    "--proxy-pass",
    "-i",
];

/// Flags naming a file whose lines are destinations (`httpx -l targets.txt`).
const SHELL_LIST_FLAGS: &[&str] = &["-l", "--list", "-iL", "-list"];

/// Whether a tool runs caller-supplied shell commands.
pub(crate) fn is_shell_tool(tool: &str) -> bool {
    matches!(tool, "bash")
}

/// Whether `host` is a syntactically valid hostname (or single label
/// such as `localhost`) for a scope rule. Underscores are tolerated
/// (they occur in real program scopes); empty labels, leading/trailing
/// hyphens, whitespace and shell/URL punctuation are not. A dotted
/// all-numeric name is a malformed IPv4 address, not a hostname —
/// `999.1.1.1` as a domain rule can never match the address the
/// operator meant, so it is rejected rather than stored as a rule
/// that silently covers nothing.
fn valid_scope_hostname(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    if host.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() == 4
        && labels
            .iter()
            .all(|label| !label.is_empty() && label.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    labels.iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    })
}

/// Why a parsed pattern can never match what the operator meant, or
/// `None` when it is well-formed. This is the install-time backstop:
/// policies arrive already parsed (grant file, restored engagement,
/// structured scope file), so a dropped entry is invisible here, but a
/// *stored* garbage pattern — `https://` with no host, `*.exa mple`,
/// a CIDR prefix past /32 from a hand-edited state file — is visible,
/// and honouring the rest of the policy would silently narrow the
/// allowlist or drop an exclusion.
fn malformed_pattern_reason(pattern: &ScopePattern) -> Option<String> {
    match pattern {
        ScopePattern::Host(host) | ScopePattern::Domain(host) => {
            // A bracketed-IPv6 entry normalizes to a bare IPv6 domain
            // rule, which does match that host string; keep it.
            if host.parse::<std::net::IpAddr>().is_ok() {
                return None;
            }
            // Stored rules are matched against normalized (lowercase,
            // no trailing dot) hosts, so an uppercase or trailing-dot
            // rule can never match what the operator meant.
            if host.ends_with('.') || host.chars().any(|c| c.is_ascii_uppercase()) {
                return Some(format!(
                    "`{}` is not in normalized host form and can never match",
                    pattern.describe()
                ));
            }
            (!valid_scope_hostname(host))
                .then(|| format!("`{}` is not a valid hostname rule", pattern.describe()))
        }
        ScopePattern::SubdomainsOf(domain) => {
            if domain.ends_with('.') || domain.chars().any(|c| c.is_ascii_uppercase()) {
                return Some(format!(
                    "`{}` is not in normalized host form and can never match",
                    pattern.describe()
                ));
            }
            (!valid_scope_hostname(domain))
                .then(|| format!("`{}` is not a valid wildcard rule", pattern.describe()))
        }
        ScopePattern::Ip(_) => None,
        ScopePattern::Ipv4Cidr { prefix, .. } => {
            (*prefix > 32).then(|| format!("`{}` has a CIDR prefix past /32", pattern.describe()))
        }
        ScopePattern::UrlPrefix(prefix) => match url::Url::parse(prefix) {
            Ok(parsed)
                if matches!(parsed.scheme(), "http" | "https" | "ws" | "wss")
                    && parsed.host_str().is_some() =>
            {
                None
            }
            _ => Some(format!(
                "`{}` is not an http(s) URL prefix with a host",
                pattern.describe()
            )),
        },
    }
}

/// Every malformed pattern in a policy, in rule order.
fn malformed_scope_reasons(policy: &ScopePolicy) -> Vec<String> {
    policy
        .in_scope
        .iter()
        .chain(policy.out_of_scope.iter())
        .filter_map(malformed_pattern_reason)
        .collect()
}

/// Validate one operator-authored scope entry strictly, returning the
/// parsed pattern or a loud, specific refusal.
///
/// [`ScopePattern::parse`] is permissive by design (it is also the
/// re-parser for described rules), and `ScopePolicy::from_lists`
/// drops whatever it cannot parse. Both behaviours silently change
/// the engagement: an unparseable in-scope entry narrows the
/// allowlist, an unparseable exclusion fails open, `example.com/api`
/// widens to the whole domain, `example.com:8080` widens to every
/// port, and an IPv6 CIDR (`2001:db8::/32`) parses to nothing at all.
/// This validator is the checked front door: every entry either means
/// exactly what it says or the whole scope is refused with the entry
/// named. IPv6 CIDR is explicitly rejected (not silently dropped)
/// until the pattern type grows a v6 range variant; an exact IPv6
/// address, an IPv4 CIDR, or a hostname rule covers the same ground
/// without pretending to a range check that does not exist.
pub fn validate_scope_entry(entry: &str) -> Result<ScopePattern, String> {
    let trimmed = entry.trim();
    let refuse = |why: &str| -> String {
        format!(
            "malformed scope entry {entry:?}: {why}; refusing the whole scope rather than silently dropping or widening it"
        )
    };
    if trimmed.is_empty() {
        return Err(refuse("entry is empty"));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(refuse("entry contains whitespace or control characters"));
    }
    // CIDR forms. Anything with a `/` that is not a URL is a CIDR
    // claim or a path claim; neither may fall through to hostname
    // parsing, where the path would be discarded and the rule widened.
    if !trimmed.contains("://") && trimmed.contains('/') {
        let (addr, _) = trimmed.split_once('/').unwrap_or((trimmed, ""));
        let addr = addr.trim_start_matches('[').trim_end_matches(']');
        if addr.contains(':') || addr.parse::<std::net::Ipv6Addr>().is_ok() {
            return Err(refuse(
                "IPv6 CIDR ranges are not supported by the scope gate; \
                 use an exact IPv6 address, an IPv4 CIDR, or a hostname rule instead",
            ));
        }
        return crate::alphacode_security_core::scope_gate::parse_ipv4_cidr(trimmed).ok_or_else(
            || {
                refuse(
                    "not a valid IPv4 CIDR (expected e.g. 203.0.113.0/24); \
                     a host/path entry must be written as a full URL prefix",
                )
            },
        );
    }
    if let Some(suffix) = trimmed.strip_prefix("*.") {
        if !valid_scope_hostname(suffix) {
            return Err(refuse(
                "wildcard suffix is not a valid hostname (no port or path; scope is host-level)",
            ));
        }
    } else if trimmed.contains('*') {
        return Err(refuse(
            "`*` is only valid as the `*.` wildcard prefix; a bare `*` authorizes nothing the gate can check",
        ));
    } else if let Some(exact) = trimmed.strip_prefix('=').or_else(|| {
        trimmed
            .get(..5)
            .filter(|prefix| prefix.eq_ignore_ascii_case("host:"))
            .map(|_| &trimmed[5..])
    }) {
        let exact = exact.trim();
        if exact.parse::<std::net::IpAddr>().is_err() && !valid_scope_hostname(exact) {
            return Err(refuse(
                "exact-host rule is not a valid hostname or IP (no port or path; scope is host-level)",
            ));
        }
    } else if trimmed.contains("://") {
        let parsed = url::Url::parse(trimmed)
            .map_err(|_| refuse("URL-prefix rule does not parse as a URL"))?;
        if !matches!(parsed.scheme(), "http" | "https" | "ws" | "wss") {
            return Err(refuse(
                "URL-prefix rule must use http, https, ws or wss; other schemes can never match a gated target",
            ));
        }
        if parsed.host_str().is_none() {
            return Err(refuse("URL-prefix rule has no host"));
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(refuse(
                "URL-prefix rule must not embed credentials; scope names a destination, not an identity",
            ));
        }
        if parsed.fragment().is_some() {
            return Err(refuse(
                "URL-prefix rule must not carry a fragment; fragments are never sent to the target",
            ));
        }
    } else if trimmed.parse::<std::net::IpAddr>().is_err() {
        // Bare host / domain. A bracketed IPv6 literal is an exact
        // address, not a hostname with punctuation.
        let bracketed_v6 = trimmed
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .is_some_and(|inner| inner.parse::<std::net::Ipv6Addr>().is_ok());
        if !bracketed_v6 && !valid_scope_hostname(trimmed) {
            return Err(refuse(
                "not a valid hostname, IP, CIDR or URL prefix (a port or path here would be silently discarded and the rule widened; use a URL prefix for an origin)",
            ));
        }
    }
    ScopePattern::parse(trimmed)
        .filter(|pattern| malformed_pattern_reason(pattern).is_none())
        .ok_or_else(|| refuse("entry does not parse to a rule the gate can enforce"))
}

/// Checked counterpart of `ScopePolicy::from_lists`: every entry is
/// validated with [`validate_scope_entry`] first, and one malformed
/// entry refuses the whole policy with every bad entry named, instead
/// of `from_lists` silently dropping it and installing a narrower
/// allowlist (or a missing exclusion). Operator channels building a
/// policy from raw lists should use this; the install-time check in
/// [`set_session_scope`] remains the backstop for policies that
/// arrive already parsed.
pub fn policy_from_lists_checked(
    in_scope: &[String],
    out_of_scope: &[String],
    enforce: bool,
    excluded_vuln_classes: &[String],
    max_rate_rps: u32,
    max_concurrent: u32,
) -> Result<ScopePolicy, String> {
    let mut errors = Vec::new();
    for entry in in_scope.iter().chain(out_of_scope.iter()) {
        if let Err(error) = validate_scope_entry(entry) {
            errors.push(error);
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    let policy = ScopePolicy::from_lists(
        in_scope,
        out_of_scope,
        enforce,
        excluded_vuln_classes,
        max_rate_rps,
        max_concurrent,
    );
    // Validation passed, so nothing may have been dropped on the way
    // in; if the counts disagree the parser and the validator have
    // drifted, and installing the result would reintroduce the
    // silent-narrowing this constructor exists to prevent.
    if policy.in_scope.len() != in_scope.len() || policy.out_of_scope.len() != out_of_scope.len() {
        return Err(
            "scope entries validated but did not all parse; refusing the policy rather than installing a narrowed scope"
                .to_string(),
        );
    }
    Ok(policy)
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
    // Malformed-scope backstop: a stored pattern that can never match
    // what the operator meant must not quietly narrow the allowlist
    // or drop an exclusion. Record why, log it loudly at install
    // time, and let `enforce_call` refuse network work until a
    // well-formed policy replaces this one.
    entry.malformed_scope = policy.as_ref().and_then(|policy| {
        let reasons = malformed_scope_reasons(policy);
        if reasons.is_empty() {
            None
        } else {
            let joined = reasons.join("; ");
            crate::alphacode_logging::warn(&format!(
                "engagement scope for session {session_id} is malformed ({joined});                  network tools are refused fail-closed until the operator re-issues a well-formed scope"
            ));
            Some(joined)
        }
    });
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
    // A malformed policy authorizes nothing, including the loopback
    // allowance this predicate exists to grant.
    if session_malformed_scope(session_id).is_some() {
        return false;
    }
    let Some(policy) = session_scope_policy(session_id) else {
        return false;
    };
    matches!(
        crate::alphacode_security_core::scope_gate::decide(&policy, target),
        crate::alphacode_security_core::scope_gate::ScopeDecision::Allowed { .. }
    )
}

/// Why the session's installed scope is malformed, when it is. The
/// gate refuses network work while this is `Some`; surfaces that
/// display scope state should show it rather than the policy summary
/// alone, which would describe a scope that is not in force.
pub fn session_malformed_scope(session_id: &str) -> Option<String> {
    SESSION_SCOPES
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .get(session_id)
        .and_then(|state| state.malformed_scope.clone())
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

/// Input keys whose value names a proxy (typed-tool `proxy` params on
/// cariddi/corsy/crlfuzz/dalfox/gospider/hakrawler/nikto/sqlmap and
/// friends). The proxy is the real first hop: checking only the final
/// destination would let an in-scope URL launder the connection
/// through an unnamed egress route, exactly like a shell `--proxy`
/// flag, so proxy values are extracted with the same rules and held
/// to the same scope policy (an unnamed loopback intercepting proxy
/// must be named in scope explicitly).
const PROXY_KEYS: &[&str] = &[
    "proxy",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "socks_proxy",
    "socks5_proxy",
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
        for (key, value) in obj {
            if PROXY_KEYS.contains(&key.to_ascii_lowercase().as_str()) {
                collect_proxy_values(value, &mut targets);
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
        if PROXY_KEYS.contains(&lower.as_str()) {
            collect_proxy_values(value, &mut targets);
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

/// Proxy values from typed input: a string, or a list of them. A
/// non-string, non-empty value is a destination the gate cannot
/// verify, so it fails closed as a dynamic target rather than being
/// waved through. An empty string disables proxying and egresses
/// nowhere new (same rule as the shell spelling).
fn collect_proxy_values(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => extract_proxy_value(s, out),
        Value::Array(items) => {
            for item in items {
                collect_proxy_values(item, out);
            }
        }
        Value::Null => {}
        _ => out.push(SHELL_DYNAMIC_TARGET.to_string()),
    }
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
                if PROXY_KEYS.contains(&lower.as_str()) {
                    collect_proxy_values(nested, out);
                } else if TARGET_KEYS.contains(&lower.as_str())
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
    if matches!(
        word,
        "-target"
            | "--target"
            | "--target-url"
            | "--url"
            | "-url"
            | "-host"
            | "--host"
            | "--hostname"
            | "-domain"
            | "--domain"
    ) {
        return true;
    }
    // `-u` is curl's credential flag (a value flag) but the
    // destination for these scanners — ffuf/feroxbuster/gobuster
    // included: their `-u` value used to be consumed as a credential
    // and discarded, which is the equals-form bypass in space form.
    if word == "-u" {
        return matches!(
            program,
            "nuclei"
                | "dalfox"
                | "sqlmap"
                | "kxss"
                | "crlfuzz"
                | "corsy"
                | "katana"
                | "httpx"
                | "ffuf"
                | "feroxbuster"
                | "gobuster"
        );
    }
    // `-d` is curl's data flag but the domain for the recon tools;
    // `-s` is gospider's site; `-h` is nikto's host.
    match word {
        "-d" => matches!(program, "subfinder" | "amass" | "dnsx"),
        "-s" => program == "gospider",
        "-h" => program == "nikto",
        _ => false,
    }
}

/// Destination-laundering flags: the operand the gate sees names an
/// in-scope host, while the flag redirects the actual connection
/// elsewhere. `--connect-to`/`--resolve` rewrite where a name
/// connects, and a proxy flag makes the proxy the real first hop
/// (which then resolves and connects on the caller's behalf, outside
/// every other check). The laundered host is therefore extracted and
/// scope-checked like any other destination; a value the gate cannot
/// parse statically is a dynamic target, refused on the same terms
/// as `curl "$TARGET"`. Both `--flag value` and `--flag=value`
/// spellings are handled — the equals form was a complete bypass,
/// because a word starting with `-` was skipped whole. (Pass A,
/// audit finding 3.)
#[derive(Clone, Copy, PartialEq, Eq)]
enum LaunderingFlag {
    ConnectTo,
    Resolve,
    Proxy,
    DnsServers,
}

fn laundering_flag(flag: &str) -> Option<LaunderingFlag> {
    match flag {
        "--connect-to" => Some(LaunderingFlag::ConnectTo),
        "--resolve" => Some(LaunderingFlag::Resolve),
        // `-x` is curl/ffuf's proxy flag; it is program-checked at the
        // call site because wget's `-x` means something else entirely.
        "--proxy" | "-proxy" | "--http-proxy" | "--https-proxy" | "--preproxy" | "--socks4"
        | "--socks4a" | "--socks5" | "--socks5-hostname" => Some(LaunderingFlag::Proxy),
        "--dns-servers" => Some(LaunderingFlag::DnsServers),
        _ => None,
    }
}

/// Push one laundered host (`host`, `host:port`, `[ipv6]:port`, or a
/// bare IPv6 literal) as a scope target. Anything that is not plainly
/// a host spelling is unparseable for gate purposes and becomes the
/// dynamic-target sentinel: guessing at a laundered destination is
/// how it stays laundered.
fn push_laundered_host(raw: &str, targets: &mut Vec<String>) {
    let host = raw.trim().trim_end_matches('.');
    let bracketed = host.starts_with('[');
    let valid = !host.is_empty()
        && host.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b':' | b'[' | b']')
        })
        && (bracketed || !host.contains(['[', ']']));
    if !valid {
        targets.push(SHELL_DYNAMIC_TARGET.to_string());
        return;
    }
    targets.push(host.to_string());
}

/// Extract the real connection host from a curl `--connect-to`
/// value: `HOST1:PORT1:HOST2:PORT2`, where HOST2:PORT2 is where the
/// connection actually goes and empty HOST1/PORT1 fields match any
/// request. HOST2 may be a bracketed IPv6 literal.
fn extract_connect_to(value: &str, targets: &mut Vec<String>) {
    if is_dynamic_word(value) {
        targets.push(SHELL_DYNAMIC_TARGET.to_string());
        return;
    }
    // Split into colon-separated fields, keeping a bracketed IPv6
    // literal (which contains colons) as one field.
    let mut fields: Vec<&str> = Vec::new();
    let mut rest = value.trim();
    loop {
        if let Some(bracketed) = rest.strip_prefix('[') {
            match bracketed.find(']') {
                Some(end) => {
                    fields.push(&rest[..end + 2]);
                    rest = &rest[end + 2..];
                    match rest.strip_prefix(':') {
                        Some(next) => rest = next,
                        None if rest.is_empty() => break,
                        None => {
                            targets.push(SHELL_DYNAMIC_TARGET.to_string());
                            return;
                        }
                    }
                }
                None => {
                    targets.push(SHELL_DYNAMIC_TARGET.to_string());
                    return;
                }
            }
        } else {
            match rest.split_once(':') {
                Some((field, next)) => {
                    fields.push(field);
                    rest = next;
                }
                None => {
                    fields.push(rest);
                    break;
                }
            }
        }
        if fields.len() > 4 {
            break;
        }
    }
    // `HOST1:PORT1:HOST2:PORT2`; a trailing empty PORT2 may be
    // omitted by the tokenizer only when the value ends at HOST2.
    if fields.len() != 4 && fields.len() != 3 {
        targets.push(SHELL_DYNAMIC_TARGET.to_string());
        return;
    }
    let host2 = fields[2].trim();
    if host2.is_empty() {
        targets.push(SHELL_DYNAMIC_TARGET.to_string());
        return;
    }
    let port2 = fields.get(3).map(|port| port.trim()).unwrap_or_default();
    if port2.is_empty() {
        push_laundered_host(host2, targets);
    } else if port2.bytes().all(|b| b.is_ascii_digit()) {
        push_laundered_host(&format!("{host2}:{port2}"), targets);
    } else {
        targets.push(SHELL_DYNAMIC_TARGET.to_string());
    }
}

/// Extract the pinned addresses from a curl `--resolve` value:
/// `[+-]HOST:PORT:ADDRESS[,ADDRESS...]`. The address list is where
/// the connection actually goes, whatever DNS would have said. The
/// `-HOST:PORT` removal form names no address and egresses nowhere,
/// so it contributes no target.
fn extract_resolve(value: &str, targets: &mut Vec<String>) {
    if is_dynamic_word(value) {
        targets.push(SHELL_DYNAMIC_TARGET.to_string());
        return;
    }
    let value = value.trim();
    let removal = value.starts_with('-');
    let value = value.trim_start_matches(['+', '-']);
    let mut parts = value.splitn(3, ':');
    let (Some(_host), Some(port)) = (parts.next(), parts.next()) else {
        targets.push(SHELL_DYNAMIC_TARGET.to_string());
        return;
    };
    let port = port.trim();
    if port != "*" && !port.bytes().all(|b| b.is_ascii_digit()) {
        targets.push(SHELL_DYNAMIC_TARGET.to_string());
        return;
    }
    match parts.next() {
        None if removal => {}
        None => targets.push(SHELL_DYNAMIC_TARGET.to_string()),
        Some(addresses) => {
            for address in addresses.split(',') {
                let address = address.trim().trim_start_matches('[').trim_end_matches(']');
                if address.is_empty() {
                    targets.push(SHELL_DYNAMIC_TARGET.to_string());
                } else {
                    push_laundered_host(address, targets);
                }
            }
        }
    }
}

/// Extract the proxy host from a proxy flag / proxy environment
/// value: `[protocol://][user:pass@]host[:port]`. An empty value
/// disables proxying in curl (`-x ""`) and egresses nowhere new, so
/// it contributes no target. The proxy is scope-checked like any
/// destination — including a loopback intercepting proxy, which the
/// operator must name in scope explicitly; that friction is the
/// point, because an unnamed proxy is an unnamed egress route.
fn extract_proxy_value(value: &str, targets: &mut Vec<String>) {
    let value = value.trim();
    if value.is_empty() {
        return;
    }
    if is_dynamic_word(value) {
        targets.push(SHELL_DYNAMIC_TARGET.to_string());
        return;
    }
    if value.contains("://") {
        let parsed = url::Url::parse(value).ok();
        match parsed
            .as_ref()
            .and_then(|parsed| parsed.host_str().map(str::to_string))
        {
            Some(host) => {
                let port = parsed.as_ref().and_then(|parsed| parsed.port());
                match port {
                    Some(port) if host.contains(':') => {
                        push_laundered_host(&format!("[{host}]:{port}"), targets)
                    }
                    Some(port) => push_laundered_host(&format!("{host}:{port}"), targets),
                    None => push_laundered_host(&host, targets),
                }
            }
            None => targets.push(SHELL_DYNAMIC_TARGET.to_string()),
        }
        return;
    }
    let authority = value.rsplit('@').next().unwrap_or(value);
    // A path after the authority is not part of a proxy spelling the
    // gate can verify; refuse rather than guess which part connects.
    if authority.contains('/') {
        targets.push(SHELL_DYNAMIC_TARGET.to_string());
        return;
    }
    push_laundered_host(authority, targets);
}

/// Extract `--dns-servers` addresses: DNS queries to an unnamed
/// resolver are egress (and a data channel) even when the eventual
/// HTTP destination is in scope.
fn extract_dns_servers(value: &str, targets: &mut Vec<String>) {
    if is_dynamic_word(value) {
        targets.push(SHELL_DYNAMIC_TARGET.to_string());
        return;
    }
    for server in value.split(',') {
        let server = server.trim().trim_start_matches('[').trim_end_matches(']');
        if server.is_empty() {
            targets.push(SHELL_DYNAMIC_TARGET.to_string());
        } else {
            push_laundered_host(server, targets);
        }
    }
}

fn extract_laundering_value(kind: LaunderingFlag, value: &str, targets: &mut Vec<String>) {
    match kind {
        LaunderingFlag::ConnectTo => extract_connect_to(value, targets),
        LaunderingFlag::Resolve => extract_resolve(value, targets),
        LaunderingFlag::Proxy => extract_proxy_value(value, targets),
        LaunderingFlag::DnsServers => extract_dns_servers(value, targets),
    }
}

/// Environment variables that route a network program through a
/// proxy. `https_proxy=http://evil curl https://in-scope.test` and
/// the `env https_proxy=… curl …` spelling launder the connection
/// exactly like `--proxy`, so assignment values are extracted the
/// same way. `no_proxy` only *exempts* hosts and egresses nowhere.
const PROXY_ENV_VARS: &[&str] = &[
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "ftp_proxy",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "FTP_PROXY",
];

/// If `word` is a proxy environment assignment, extract its proxy
/// host. Returns whether the word was such an assignment.
fn extract_proxy_assignment(word: &str, targets: &mut Vec<String>) -> bool {
    let Some((name, value)) = word.split_once('=') else {
        return false;
    };
    if !PROXY_ENV_VARS.contains(&name) {
        return false;
    }
    extract_proxy_value(value, targets);
    true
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
            .filter(|token| !token.is_operator && !token.is_redirect_target())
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
    // Skip leading environment assignments (`FOO=bar curl ...`). A
    // proxy assignment (`https_proxy=http://evil curl …`) is held
    // pending: it only egresses if the program it arms can egress,
    // so `https_proxy=… ls` stays a local command while the same
    // assignment in front of `curl`/`sh -c`/an interpreter is
    // scope-checked like a `--proxy` flag.
    let mut pending_proxy_targets: Vec<String> = Vec::new();
    let mut idx = 0;
    while idx < words.len() && is_shell_assignment(words[idx]) {
        extract_proxy_assignment(words[idx], &mut pending_proxy_targets);
        idx += 1;
    }
    if idx >= words.len() {
        // Assignment-only segment: it arms every later segment of
        // this shell invocation, like `export`.
        targets.extend(pending_proxy_targets);
        return;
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
                extract_proxy_assignment(word, &mut pending_proxy_targets);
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

    // `export https_proxy=…` arms the rest of the command line; the
    // proxy host is checked now because the segment that eventually
    // egresses through it will not name it again.
    if program == "export" {
        for word in &words[idx..] {
            extract_proxy_assignment(word, targets);
        }
        return;
    }
    if is_shell_script_program(&program)
        || SHELL_INTERPRETER_PROGRAMS.contains(&program.as_str())
        || SHELL_NETWORK_PROGRAMS.contains(&program.as_str())
    {
        targets.append(&mut pending_proxy_targets);
    }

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
            // `--flag=value` / `-flag=value` spellings. A word
            // starting with `-` used to be skipped whole, so every
            // equals form — target, list, connect-to, resolve,
            // proxy — bypassed extraction entirely. Classify by the
            // flag part: laundering flags extract their laundered
            // host, target/list flags extract their value, known
            // value flags (headers, bodies, output paths, referer,
            // origin) are data, and an unknown flag carrying a URL
            // is treated as naming a destination, because in a
            // network program that is what a URL value almost always
            // is. An unknown flag with a non-URL value
            // (`--threads=8`, `--exclude=host`) names no destination
            // spelling the gate recognises and is left alone.
            if word.starts_with('-')
                && let Some((flag, value)) = word.split_once('=')
            {
                if let Some(kind) = laundering_flag(flag) {
                    extract_laundering_value(kind, value, targets);
                } else if flag == "-x" && matches!(program.as_str(), "curl" | "curl.exe" | "ffuf") {
                    extract_proxy_value(value, targets);
                } else if flag == "-J" && matches!(program.as_str(), "ssh" | "scp" | "sftp") {
                    // Jump host: the first real connection.
                    extract_proxy_value(value, targets);
                } else if SHELL_LIST_FLAGS.contains(&flag) {
                    targets.extend(read_target_list(value, working_dir));
                } else if is_shell_target_flag(&program, flag) {
                    push_shell_operand(value, working_dir, targets);
                } else if SHELL_VALUE_FLAGS.contains(&flag) {
                    // Data value, not a destination.
                } else if value.contains("://") {
                    push_shell_operand(value, working_dir, targets);
                }
                continue;
            }
            // Space-form laundering flags, checked before the value
            // table: `-x`/`--proxy` sat in SHELL_VALUE_FLAGS, so the
            // proxy host was consumed and discarded.
            if let Some(kind) = laundering_flag(word) {
                match words.get(idx) {
                    Some(value) => {
                        extract_laundering_value(kind, value, targets);
                        idx += 1;
                    }
                    None => targets.push(SHELL_DYNAMIC_TARGET.to_string()),
                }
                continue;
            }
            if (word == "-x" && matches!(program.as_str(), "curl" | "curl.exe" | "ffuf"))
                || (word == "-J" && matches!(program.as_str(), "ssh" | "scp" | "sftp"))
            {
                match words.get(idx) {
                    Some(value) => {
                        extract_proxy_value(value, targets);
                        idx += 1;
                    }
                    None => targets.push(SHELL_DYNAMIC_TARGET.to_string()),
                }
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
            // Attached short-flag values: `-xhttp://proxy` (curl),
            // `-uhttps://target` (scanners), `-ltargets.txt`,
            // `-devil.test` (subfinder). Also a combined curl flag
            // group ending in `x` (`-sSx proxy`) takes the next word
            // as the proxy.
            if word.is_ascii() && word.starts_with('-') && !word.starts_with("--") && word.len() > 2
            {
                let (short, attached) = word.split_at(2);
                if short == "-x" && matches!(program.as_str(), "curl" | "curl.exe" | "ffuf") {
                    extract_proxy_value(attached, targets);
                    continue;
                }
                if short == "-J" && matches!(program.as_str(), "ssh" | "scp" | "sftp") {
                    extract_proxy_value(attached, targets);
                    continue;
                }
                // Combined group with attached proxy: `-sxhttp://…`.
                if matches!(program.as_str(), "curl" | "curl.exe")
                    && let Some(x_at) = word[1..].find('x')
                    && word[1..1 + x_at].chars().all(|c| c.is_ascii_alphabetic())
                    && x_at + 2 < word.len()
                    && (word[x_at + 2..].contains("://")
                        || (word[x_at + 2..].contains('.') && word[x_at + 2..].contains(':')))
                {
                    extract_proxy_value(&word[x_at + 2..], targets);
                    continue;
                }
                if SHELL_LIST_FLAGS.contains(&short) {
                    targets.extend(read_target_list(attached, working_dir));
                    continue;
                }
                if is_shell_target_flag(&program, short) {
                    push_shell_operand(attached, working_dir, targets);
                    continue;
                }
                if matches!(program.as_str(), "curl" | "curl.exe")
                    && word[1..].chars().all(|c| c.is_ascii_alphabetic())
                    && word.ends_with('x')
                {
                    match words.get(idx) {
                        Some(value) => {
                            extract_proxy_value(value, targets);
                            idx += 1;
                        }
                        None => targets.push(SHELL_DYNAMIC_TARGET.to_string()),
                    }
                    continue;
                }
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
/// scanned (`-c`/`-e`/`--eval`, wherever it sits among the flags,
/// and the joined remainder, which is how a heredoc body reaches the
/// tokenizer); a script-file operand names no static destination
/// here and is refused in hunt mode by
/// [`shell_script_file_refusal`] instead, so `python3 exploit.py`
/// cannot launder egress through a file the gate never read, while
/// `python3 -c 'requests.get("https://…")'` is gated on its literal
/// target and network code with no literal target is refused as
/// dynamic, consistent with `curl "$TARGET"`.
/// Inline-code flags per interpreter. The flag need not be the first
/// argument: `python3 -u -c '…'` and `node --no-warnings -e '…'`
/// used to name no target at all because only `args.first()` was
/// checked, which made one innocuous flag a complete bypass.
fn interpreter_inline_flags(program: &str) -> &'static [&'static str] {
    match program {
        "node" | "nodejs" | "node.exe" => &["-e", "--eval", "-p", "--print"],
        "perl" | "perl.exe" => &["-e", "-E"],
        "ruby" | "ruby.exe" | "lua" | "lua.exe" | "Rscript" | "Rscript.exe" => &["-e"],
        "php" | "php.exe" => &["-r"],
        // awk's program is its first operand, not a flag value.
        "awk" | "gawk" | "mawk" | "nawk" => &[],
        _ => &["-c"],
    }
}

/// Interpreter flags whose following word is a value, so the scan
/// for the inline flag / script operand does not mistake the value
/// for either.
fn interpreter_value_flags(program: &str) -> &'static [&'static str] {
    match program {
        "python" | "python3" | "python.exe" | "python3.exe" => {
            &["-W", "-X", "--check-hash-based-pycs"]
        }
        "node" | "nodejs" | "node.exe" => &["-r", "--require", "--input-type"],
        "ruby" | "ruby.exe" => &["-I", "-r", "-C", "--encoding"],
        "perl" | "perl.exe" => &["-I", "-M", "-m", "-x"],
        "php" | "php.exe" => &["-d", "-c", "-z"],
        "awk" | "gawk" | "mawk" | "nawk" => &["-F", "-v", "--field-separator", "--assign"],
        _ => &[],
    }
}

/// The inline code of an interpreter segment, when it has any.
/// Returns `None` for a script-file / module / stdin segment (the
/// hunt-mode script refusal handles those; they name no static
/// destination here) and for a bare version/help invocation.
fn interpreter_inline_code(program: &str, args: &[&str]) -> Option<String> {
    let inline_flags = interpreter_inline_flags(program);
    let value_flags = interpreter_value_flags(program);
    let mut idx = 0;
    while idx < args.len() {
        let arg = args[idx];
        idx += 1;
        if inline_flags.contains(&arg) {
            return Some(args[idx..].join(" "));
        }
        // Attached inline code: `-eCODE`, and combined short groups
        // ending in the inline flag (`python3 -uc '…'`). ASCII only,
        // so byte slicing cannot split a character.
        if arg.is_ascii() && arg.starts_with('-') && !arg.starts_with("--") && arg.len() > 2 {
            let (short, attached) = arg.split_at(2);
            if inline_flags.contains(&short) {
                let mut code = attached.to_string();
                if idx < args.len() {
                    code.push(' ');
                    code.push_str(&args[idx..].join(" "));
                }
                return Some(code);
            }
            if inline_flags.iter().any(|flag| {
                flag.len() == 2
                    && arg[1..].chars().all(|c| c.is_ascii_alphabetic())
                    && arg.ends_with(&flag[1..])
            }) {
                return Some(args[idx..].join(" "));
            }
        }
        if arg == "--" {
            return None;
        }
        // `awk -f prog.awk`: the program is a file, not the operand.
        if matches!(program, "awk" | "gawk" | "mawk" | "nawk")
            && (matches!(arg, "-f" | "--file") || (arg.starts_with("-f") && arg.len() > 2))
        {
            return None;
        }
        if value_flags.contains(&arg) {
            idx += 1;
            continue;
        }
        if !arg.starts_with('-') {
            // First operand: awk's inline program, or another
            // interpreter's script file.
            if matches!(program, "awk" | "gawk" | "mawk" | "nawk") {
                let mut code = arg.to_string();
                if idx < args.len() {
                    code.push(' ');
                    code.push_str(&args[idx..].join(" "));
                }
                return Some(code);
            }
            return None;
        }
    }
    None
}

fn collect_interpreter_targets(program: &str, args: &[&str], targets: &mut Vec<String>) {
    let Some(code) = interpreter_inline_code(program, args) else {
        return;
    };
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

/// Script-file refusal for hunt mode (a scope policy is installed).
///
/// A script file's contents were never egress-checked: `sh hunt.sh`,
/// `python3 exploit.py`, `./scan.sh`, `source env.sh`, a bare
/// interpreter reading a heredoc, and a network program driven by a
/// config file (`curl -K hunt.conf`, whose lines can name URLs,
/// proxies and connect-to rewrites) all execute destinations the
/// gate cannot see. In a scoped session those are refused with a
/// route-around, on the same fail-closed terms as a dynamic target;
/// inline spellings (`sh -c '…'`, `python3 -c '…'`) stay available
/// because the gate re-parses them and checks their literal
/// destinations, and native network tools stay available because
/// they are gated directly. Sessions with no scope installed
/// (ordinary coding) never reach this check — [`enforce_call`]
/// returns before it — so `cargo test`, `./build.sh` and
/// `python3 script.py` in a coding session are completely
/// unaffected. (Pass A, audit finding 3.)
///
/// Deliberate residuals, named rather than hidden: build systems
/// (`make`, `cargo test` running a build script), compiled binaries
/// with no script extension (`./scanner`), and `find -exec …` can
/// still execute unchecked code in a scoped session. Refusing those
/// would refuse ordinary local work in every hunt; they belong to a
/// later slice with its own friction budget.
pub(crate) fn shell_script_file_refusal(command: &str) -> Option<String> {
    script_refusal_in_command(command, 0)
}

fn script_refusal_message(what: &str) -> String {
    format!(
        "Engagement scope block: this shell command would execute {what}, whose contents \
         were not egress-checked against the authorized scope, so it is refused in hunt \
         mode rather than assumed in-scope. Route around it: inline the commands \
         (`sh -c '…'` / `python3 -c '…'` with literal in-scope targets, which the gate \
         re-parses), or use the native network tools (`httpflow`, `webfetch`, `probe`, \
         the scanner tools) with literal targets. Record this denial and continue with \
         in-scope surface instead of retrying script-file spellings."
    )
}

fn script_refusal_in_command(command: &str, depth: usize) -> Option<String> {
    if depth > MAX_SHELL_NESTING_DEPTH {
        return Some(script_refusal_message(
            "a shell script nested too deeply for the scope gate to re-parse",
        ));
    }
    for segment in crate::alphacode_command_risk::split_segments(command) {
        let words: Vec<&str> = segment
            .iter()
            .filter(|token| !token.is_operator && !token.is_redirect_target())
            .map(|token| token.text.as_str())
            .collect();
        if let Some(refusal) = script_refusal_in_segment(&words, depth) {
            return Some(refusal);
        }
    }
    None
}

/// Whether a program word names a script file directly
/// (`./hunt.sh`, `scripts/scan.py`, `exploit.ps1`).
fn is_direct_script_path(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    [
        ".sh", ".bash", ".zsh", ".ksh", ".fish", ".py", ".pyw", ".pl", ".pm", ".rb", ".js", ".mjs",
        ".cjs", ".ts", ".php", ".lua", ".ps1", ".psm1", ".bat", ".cmd", ".awk",
    ]
    .iter()
    .any(|extension| lower.ends_with(extension))
}

fn script_refusal_in_segment(words: &[&str], depth: usize) -> Option<String> {
    // Mirror the target gate's program resolution: strip assignments,
    // unwrap wrappers, so `sudo sh hunt.sh` and `env python3 x.py`
    // are refused exactly like the bare spellings.
    let mut idx = 0;
    while idx < words.len() && is_shell_assignment(words[idx]) {
        idx += 1;
    }
    loop {
        let &word = words.get(idx)?;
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
                    return words
                        .get(idx + 1)
                        .and_then(|script| script_refusal_in_command(script, depth + 1));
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

    let &word = words.get(idx)?;
    let program_word = word;
    let program = shell_program_name(word);
    idx += 1;
    let args = &words[idx..];

    if program == "eval" {
        let script = args.join(" ");
        return if script.is_empty() {
            None
        } else {
            script_refusal_in_command(&script, depth + 1)
        };
    }

    // `source file` / `. file` execute the file in this shell.
    if program == "source" || program == "." {
        return args
            .iter()
            .find(|arg| !arg.starts_with('-'))
            .map(|file| script_refusal_message(&format!("the sourced script file `{file}`")));
    }

    if is_shell_script_program(&program) {
        return shell_program_script_refusal(&program, args, depth);
    }

    if SHELL_INTERPRETER_PROGRAMS.contains(&program.as_str()) {
        return interpreter_script_refusal(&program, args);
    }

    // `awk -f prog.awk` / `sed -f prog.sed`: the program comes from
    // a file. Inline awk is handled as interpreter code above.
    if matches!(
        program.as_str(),
        "sed" | "gsed" | "awk" | "gawk" | "mawk" | "nawk"
    ) && args
        .iter()
        .any(|arg| matches!(*arg, "-f" | "--file") || (arg.starts_with("-f") && arg.len() > 2))
    {
        return Some(script_refusal_message(&format!(
            "a `{program}` program file (`-f`), whose contents name unchecked destinations"
        )));
    }

    // A network program driven by a config file: the file's lines
    // can name URLs, proxies and connect-to rewrites the gate never
    // saw (`curl -K hunt.conf`).
    if SHELL_NETWORK_PROGRAMS.contains(&program.as_str()) {
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            let config_value = if matches!(*arg, "-K" | "--config" | "-config" | "--config-file") {
                iter.next().copied()
            } else if let Some((flag, value)) = arg.split_once('=') {
                matches!(flag, "-K" | "--config" | "-config" | "--config-file").then_some(value)
            } else if arg.starts_with("-K") && arg.len() > 2 && program.starts_with("curl") {
                Some(&arg[2..])
            } else {
                None
            };
            if let Some(file) = config_value {
                return Some(script_refusal_message(&format!(
                    "the `{program}` config file `{file}`, whose contents can name unchecked destinations"
                )));
            }
        }
        return None;
    }

    if is_direct_script_path(program_word) {
        return Some(script_refusal_message(&format!(
            "the script file `{program_word}`"
        )));
    }
    None
}

/// Script-file analysis for a shell program's arguments. Inline
/// `-c`/`-Command`/`/c` scripts are re-parsed (their inner segments
/// get the same refusal); a script-file operand, an encoded
/// command, or a bare shell reading its program from stdin is
/// refused. Version/help and `sh -n` (syntax check, executes
/// nothing) stay available.
fn shell_program_script_refusal(program: &str, args: &[&str], depth: usize) -> Option<String> {
    let windows_shell = matches!(
        program,
        "powershell" | "powershell.exe" | "pwsh" | "pwsh.exe" | "cmd" | "cmd.exe"
    );
    let mut idx = 0;
    while idx < args.len() {
        let arg = args[idx];
        idx += 1;
        if matches!(
            arg,
            "--version" | "--help" | "-Version" | "-Help" | "-h" | "-?"
        ) && windows_shell
        {
            return None;
        }
        if matches!(arg, "--version" | "--help" | "/?") {
            return None;
        }
        // Startup files execute before the inline script, unchecked.
        if matches!(arg, "--rcfile" | "--init-file") {
            let file = args.get(idx).copied().unwrap_or_default();
            return Some(script_refusal_message(&format!(
                "the shell startup file `{file}`, which executes before the inline script"
            )));
        }
        // Flags whose following word is a value, not a script file.
        if matches!(
            arg,
            "-o" | "+o" | "-ExecutionPolicy" | "-WindowStyle" | "-InputFormat" | "-OutputFormat"
        ) {
            idx += 1;
            continue;
        }
        // Encoded commands are opaque by construction.
        if matches!(arg, "-EncodedCommand" | "-enc" | "-ec" | "-encodedcommand") {
            return Some(script_refusal_message(
                "an encoded shell command, which the scope gate cannot re-parse",
            ));
        }
        if matches!(arg, "-File" | "-f" | "-file") && windows_shell {
            let file = args.get(idx).copied().unwrap_or_default();
            return Some(script_refusal_message(&format!("the script file `{file}`")));
        }
        let is_inline_flag = arg == "-c"
            || arg == "-Command"
            || arg.eq_ignore_ascii_case("/c")
            || (arg.is_ascii()
                && arg.len() > 2
                && arg.starts_with('-')
                && !arg.starts_with("--")
                && arg[1..].chars().all(|c| c.is_ascii_alphabetic())
                && arg[1..].contains('c')
                && !windows_shell);
        if is_inline_flag {
            return args
                .get(idx)
                .and_then(|script| script_refusal_in_command(script, depth + 1));
        }
        if arg == "-n" && !windows_shell {
            // Syntax check only; nothing executes.
            return None;
        }
        if arg == "--" {
            return args
                .get(idx)
                .map(|file| script_refusal_message(&format!("the script file `{file}`")));
        }
        if !arg.starts_with('-') && !arg.starts_with('/') {
            return Some(script_refusal_message(&format!("the script file `{arg}`")));
        }
        if arg == "-" || arg == "-s" || arg.eq_ignore_ascii_case("/k") {
            return Some(script_refusal_message(
                "a shell script read from stdin, whose contents the scope gate cannot see",
            ));
        }
    }
    // Flags only, no inline script: the shell reads its program
    // from stdin (a heredoc in this tool), which is a script file
    // by another route.
    Some(script_refusal_message(
        "a shell script read from stdin, whose contents the scope gate cannot see",
    ))
}

/// Script-file analysis for an interpreter's arguments. Inline code
/// is allowed here (its literal destinations are gated by
/// [`collect_interpreter_targets`]); a script-file operand, a
/// module execution (`python3 -m …`), a required/loaded file
/// (`node -r ./hook.js`, `lua -l lib`), or a bare interpreter
/// reading stdin is refused. Version/help stay available.
fn interpreter_script_refusal(program: &str, args: &[&str]) -> Option<String> {
    if interpreter_inline_code(program, args).is_some() {
        // Inline code can still preload a file first
        // (`node -r ./hook.js -e '…'`); that file executes
        // unchecked before the checked code runs.
        let mut idx = 0;
        while idx < args.len() {
            let arg = args[idx];
            idx += 1;
            if matches!(arg, "-r" | "--require" | "-l")
                && matches!(
                    program,
                    "node" | "nodejs" | "node.exe" | "ruby" | "ruby.exe" | "lua" | "lua.exe"
                )
            {
                let file = args.get(idx).copied().unwrap_or_default();
                // A bare module name (`ruby -r json -e …`) is a
                // library preload, not a script file the caller
                // wrote; a path-like value is. Lua's `-l` loads a
                // library that is itself the egress surface
                // (`-l socket`), so it is refused either way.
                let path_like = file.contains(['/', '\\']) || is_direct_script_path(file);
                if !path_like && !matches!(program, "lua" | "lua.exe") {
                    continue;
                }
                return Some(script_refusal_message(&format!(
                    "the preloaded file `{file}` (`{arg}`), which executes before the inline code"
                )));
            }
            if interpreter_inline_flags(program).contains(&arg) {
                break;
            }
        }
        return None;
    }
    let value_flags = interpreter_value_flags(program);
    let mut idx = 0;
    while idx < args.len() {
        let arg = args[idx];
        idx += 1;
        if matches!(arg, "--version" | "-V" | "-v" | "--help" | "-h" | "-help") {
            return None;
        }
        if arg == "-m" && matches!(program, "python" | "python3" | "python.exe" | "python3.exe") {
            let module = args.get(idx).copied().unwrap_or_default();
            return Some(script_refusal_message(&format!(
                "the Python module `{module}` (`-m`), whose code was not egress-checked"
            )));
        }
        if matches!(arg, "-f" | "--file")
            && matches!(
                program,
                "php" | "php.exe" | "awk" | "gawk" | "mawk" | "nawk"
            )
        {
            let file = args.get(idx).copied().unwrap_or_default();
            return Some(script_refusal_message(&format!("the script file `{file}`")));
        }
        if arg == "--" {
            return args
                .get(idx)
                .map(|file| script_refusal_message(&format!("the script file `{file}`")));
        }
        if value_flags.contains(&arg) {
            idx += 1;
            continue;
        }
        if !arg.starts_with('-') || arg == "-" {
            return Some(script_refusal_message(&format!("the script file `{arg}`")));
        }
    }
    Some(script_refusal_message(
        "an interpreter script read from stdin, whose contents the scope gate cannot see",
    ))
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
                .filter(|token| !token.is_operator && !token.is_redirect_target())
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
                        && interpreter_inline_code(&program, &words[idx + 1..]).is_some())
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
            .filter(|token| !token.is_operator && !token.is_redirect_target())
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
            "-i" | "--include" => {}
            "-x" => {
                // Proxy value, not a request destination.
                idx += 1;
            }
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
         Record this as SCOPE_BLOCKED (host + reason) and continue with in-scope surface; do not \
         retry the same out-of-scope target. If this target should be tested, add it to the \
         engagement scope first (operator decision)."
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
         fail-closed, so an unmatched target is refused.{hint} First check the \
         published program policy: if the host is in the program's published scope, \
         record that evidence; widening beyond the operator instruction/program \
         policy is an operator decision. Record the host as scope-blocked and \
         continue with in-scope surface instead of retrying variants.",
        rules.join(", ")
    )
}

fn dynamic_shell_target_message(tool: &str) -> String {
    format!(
        "Engagement scope block: `{tool}` would run a network command whose destination is \
         only known when the shell expands it (a variable or command substitution). The scope \
         gate cannot verify an unknown destination, so it is refused rather than assumed \
         in-scope. Record as SCOPE_BLOCKED and continue with in-scope surface; do not retry \
         the same unresolved command. Write the target literally, or run the request through \
         `webfetch`/`httpflow`."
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
                .is_some_and(crate::alphacode_command_risk::is_engagement_grant_path)
            // Engagement state holds operator session/identity headers;
            // same refusal, same reason (credential exfiltration / forgery).
            || crate::alphacode_command_risk::is_engagement_state_path(Path::new(value))
            || crate::alphacode_command_risk::is_engagement_state_path(&resolved)
            || canonical
                .as_deref()
                .is_some_and(crate::alphacode_command_risk::is_engagement_state_path);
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
                    .is_some_and(crate::alphacode_command_risk::is_engagement_grant_dir)
                || crate::alphacode_command_risk::is_engagement_state_path(Path::new(value))
                || crate::alphacode_command_risk::is_engagement_state_path(&resolved))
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

/// Refusal for a hunt-mode tool call that would touch an Alphacode-home
/// trust store (`config.toml` hooks, `mcp.json` trusted servers,
/// `devices.json` paired-device tokens), or `None` when it does not.
///
/// Hunt mode is "an engagement scope is installed": target content can
/// steer the model, and one write to any of these files is persistence
/// in later sessions (a hook that executes, an MCP server that
/// auto-connects, a paired device). They therefore get the grant
/// file's guard for the duration of the hunt. Outside hunt mode this
/// is never consulted — editing the operator's own config is
/// legitimate coding-session work — and the operator's own channels
/// (GUI connectors hub, CLI) do not pass through the registry.
///
/// Path-bearing fields are inspected recursively (a nested
/// `file_path` is still a path), never content fields: writing a
/// report that *mentions* `~/.alphacode/mcp.json` stays allowed.
/// Shell commands and patch headers name their targets in text, so
/// those spellings are scanned too.
fn trust_store_refusal(ctx: &ToolContext, tool: &str, input: &Value) -> Option<String> {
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
    fn collect_path_values(value: &Value, budget: &mut usize, out: &mut Vec<String>) {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        match value {
            Value::Array(items) => {
                for item in items {
                    collect_path_values(item, budget, out);
                }
            }
            Value::Object(map) => {
                for (key, nested) in map {
                    if PATH_FIELDS.contains(&key.to_ascii_lowercase().as_str())
                        && let Some(text) = nested.as_str()
                    {
                        out.push(text.trim().to_string());
                    }
                    collect_path_values(nested, budget, out);
                }
            }
            _ => {}
        }
    }
    let refusal = |value: &str| {
        format!(
            "Refusing `{tool}` on `{value}`: it is an Alphacode-home trust store \
             (config.toml hooks, mcp.json trusted servers, or devices.json \
             paired-device tokens). In hunt mode agent tools may neither read \
             nor write it — one write would persist into later sessions. Ask \
             the operator to make the change outside agent tools instead, and \
             continue with in-scope surface."
        )
    };
    let mut values = Vec::new();
    collect_path_values(input, &mut 512, &mut values);
    for value in &values {
        if value.is_empty() {
            continue;
        }
        let resolved = ctx.resolve_path(Path::new(value));
        let canonical = resolved.canonicalize().ok();
        if crate::alphacode_command_risk::is_trust_store_path(Path::new(value))
            || crate::alphacode_command_risk::is_trust_store_path(&resolved)
            || canonical
                .as_deref()
                .is_some_and(crate::alphacode_command_risk::is_trust_store_path)
        {
            return Some(refusal(value));
        }
    }
    // A `file:` URL naming a trust store is a local read in URL clothes.
    if let Some(object) = input.as_object() {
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
            let path_text = format!("/{}", rest.trim_start_matches('/'));
            if crate::alphacode_command_risk::is_trust_store_path(Path::new(&path_text))
                || crate::alphacode_command_risk::is_trust_store_path(Path::new(rest))
            {
                return Some(refusal(value));
            }
        }
    }
    // Shell text: `cat ~/.alphacode/config.toml`, `cp x $ALPHACODE_HOME/mcp.json`,
    // and the two-step `cd ~/.alphacode && cat devices.json`, where no
    // single word names the store but the command as a whole does.
    if is_shell_tool(tool) {
        let command = input
            .get("command")
            .and_then(Value::as_str)
            .or_else(|| input.as_str())
            .unwrap_or_default();
        let mut names_home_dir = false;
        let mut bare_store_name: Option<&str> = None;
        for word in command.split_whitespace() {
            let word = word.trim_matches(|c| matches!(c, '"' | '\'' | '`' | ';' | '(' | ')'));
            if crate::alphacode_command_risk::shell_word_names_trust_store(word) {
                return Some(refusal(word));
            }
            if crate::alphacode_command_risk::is_engagement_grant_dir(Path::new(word)) {
                names_home_dir = true;
            }
            if crate::alphacode_command_risk::is_trust_store_path(Path::new(&format!(
                ".alphacode/{word}"
            ))) {
                bare_store_name = Some(word);
            }
        }
        if names_home_dir && let Some(name) = bare_store_name {
            return Some(refusal(name));
        }
    }
    // Patch bodies name their targets in header lines, not path fields.
    if matches!(tool, "apply_patch" | "patch")
        && let Some(object) = input.as_object()
    {
        for field in [
            "patch_text",
            "patch",
            "patch_content",
            "content",
            "diff",
            "text",
        ] {
            let Some(body) = object.get(field).and_then(Value::as_str) else {
                continue;
            };
            for line in body.lines() {
                let target = [
                    "*** Add File:",
                    "*** Update File:",
                    "*** Delete File:",
                    "*** Move to:",
                ]
                .iter()
                .find_map(|prefix| line.strip_prefix(prefix))
                .or_else(|| line.strip_prefix("+++ "))
                .or_else(|| line.strip_prefix("--- "));
                let Some(target) = target else { continue };
                let target = target.trim().split('\t').next().unwrap_or_default().trim();
                let target = target
                    .strip_prefix("a/")
                    .or_else(|| target.strip_prefix("b/"))
                    .unwrap_or(target);
                if target.is_empty() || target == "/dev/null" {
                    continue;
                }
                let resolved = ctx.resolve_path(Path::new(target));
                if crate::alphacode_command_risk::is_trust_store_path(Path::new(target))
                    || crate::alphacode_command_risk::is_trust_store_path(&resolved)
                {
                    return Some(refusal(target));
                }
            }
        }
    }
    None
}

/// Whether a cookie domain is a plain host spelling the gate can
/// decide on: no scheme, path, port, userinfo, or wildcard. Anything
/// else is unverifiable and must not be waved through as a domain.
fn plain_cookie_domain(raw: &str) -> Option<String> {
    let domain = raw.trim().trim_start_matches('.').trim_end_matches('.');
    if domain.is_empty()
        || domain.contains(['/', ':', '@', '*', '?', '#'])
        || domain.contains(char::is_whitespace)
    {
        return None;
    }
    Some(domain.to_ascii_lowercase())
}

/// Whether `domain` (and every subdomain a `Domain=` cookie for it
/// would reach) is covered by the installed scope, with no exclusion
/// overlapping that subtree. Setting a domain cookie is a write to
/// every host under it, so an exact-host or URL-prefix grant — which
/// covers one host or one path — cannot authorize it.
fn cookie_domain_write_covered(policy: &ScopePolicy, domain: &str) -> bool {
    let under = |host: &str, parent: &str| host == parent || host.ends_with(&format!(".{parent}"));
    let covered = policy.in_scope.iter().any(|pattern| match pattern {
        ScopePattern::Domain(parent) => under(domain, parent),
        ScopePattern::SubdomainsOf(parent) => domain != parent && under(domain, parent),
        ScopePattern::Ip(ip) => domain.parse::<std::net::IpAddr>().ok().as_ref() == Some(ip),
        ScopePattern::Host(_) | ScopePattern::Ipv4Cidr { .. } | ScopePattern::UrlPrefix(_) => false,
    });
    if !covered {
        return false;
    }
    // An exclusion anywhere inside (or covering) the cookie's subtree
    // means the write would reach an excluded host.
    !policy.out_of_scope.iter().any(|pattern| match pattern {
        ScopePattern::Host(host)
        | ScopePattern::Domain(host)
        | ScopePattern::SubdomainsOf(host) => under(host, domain) || under(domain, host),
        ScopePattern::Ip(ip) => domain.parse::<std::net::IpAddr>().ok().as_ref() == Some(ip),
        ScopePattern::Ipv4Cidr { .. } => domain.parse::<std::net::Ipv4Addr>().is_ok(),
        ScopePattern::UrlPrefix(prefix) => url::Url::parse(prefix)
            .ok()
            .and_then(|parsed| parsed.host_str().map(str::to_string))
            .is_some_and(|host| under(&host, domain) || under(domain, &host)),
    })
}

/// Hunt-mode refusal for browser actions whose credential reach the
/// destination-URL gate cannot see: cookie reads/writes (which named
/// no target at all, so an unfiltered `get_cookies` dumped every
/// domain's cookies, HttpOnly included) and the raw
/// `provider_command` passthrough (which can spell any bridge action,
/// cookie dump included, under caller-owned params).
///
/// Cookie access requires an explicitly in-scope domain or URL — an
/// `Allowed` decision, not merely "not excluded". A denylist-only
/// policy declares no in-scope domains to filter to, so it authorizes
/// no cookie access; that is stricter than network egress on purpose,
/// because cookies are credentials, not requests. In-scope probing
/// is unaffected: naming the target domain the hunt already declared
/// is all it takes, and the browser tool additionally filters the
/// returned jar to in-scope domains before rendering.
fn browser_scope_refusal(tool: &str, input: &Value, policy: &ScopePolicy) -> Option<String> {
    if tool != "browser" {
        return None;
    }
    let object = input.as_object()?;
    let action = object
        .get("action")
        .and_then(Value::as_str)
        .map(super::normalize_browser_action)
        .unwrap_or_default();
    if action == "provider_command" {
        return Some(
            "Engagement scope block: `browser` action `provider_command` is a raw \
             bridge passthrough whose params the scope gate cannot verify (it can \
             spell a cookie dump for any domain), so it is refused in hunt mode. \
             Use the typed browser actions, which are scope-checked."
                .to_string(),
        );
    }
    if !matches!(action, "get_cookies" | "set_cookies" | "delete_cookie") {
        return None;
    }
    let allowed = |target: &str| {
        matches!(
            crate::alphacode_security_core::scope_gate::decide(policy, target),
            ScopeDecision::Allowed { .. }
        )
    };
    let url = object.get("url").and_then(Value::as_str).map(str::trim);
    let cookie_domain = object
        .get("cookie_domain")
        .and_then(Value::as_str)
        .map(str::trim);
    let refusal = |detail: String| {
        format!(
            "Engagement scope block: `browser` action `{action}` {detail}. Cookie \
             access in hunt mode requires an explicitly in-scope `cookie_domain` \
             or `url`; an unfiltered cookie read would dump every domain's \
             cookies (HttpOnly included) from the operator's browser. Record as SCOPE_BLOCKED \
             and continue with in-scope surface; do not retry the same unscoped cookie action. \
             Name the in-scope target domain and retry with that domain."
        )
    };
    // A named URL must itself be in scope for every cookie action.
    if let Some(url) = url.filter(|url| !url.is_empty()) {
        let parsed = url::Url::parse(url).ok();
        let usable = parsed.as_ref().is_some_and(|parsed| {
            matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some()
        });
        if !usable || !allowed(url) {
            return Some(refusal(format!("names URL `{url}`, which is not in scope")));
        }
    }
    match action {
        "get_cookies" | "delete_cookie" => {
            match cookie_domain.filter(|domain| !domain.is_empty()) {
                Some(raw) => match plain_cookie_domain(raw) {
                    Some(domain) if allowed(&domain) => None,
                    _ => Some(refusal(format!(
                        "names cookie domain `{raw}`, which is not an in-scope domain"
                    ))),
                },
                None if url.is_some_and(|url| !url.is_empty()) => None,
                None => Some(refusal(
                    "names no `cookie_domain` or `url`, so it would read cookies \
                     for every domain"
                        .to_string(),
                )),
            }
        }
        "set_cookies" => {
            let Some(cookies) = object.get("cookies").and_then(Value::as_array) else {
                return Some(refusal("carries no cookie list to scope-check".to_string()));
            };
            if cookies.is_empty() {
                return None;
            }
            for cookie in cookies {
                match cookie.get("domain").and_then(Value::as_str) {
                    Some(raw) => match plain_cookie_domain(raw) {
                        Some(domain) if cookie_domain_write_covered(policy, &domain) => {}
                        _ => {
                            return Some(refusal(format!(
                                "would set a domain cookie for `{raw}`, whose whole \
                                 subdomain subtree is not in scope"
                            )));
                        }
                    },
                    // Host-only cookie addressed by the (already checked)
                    // URL; without one the bridge cannot address it either.
                    None if url.is_some_and(|url| !url.is_empty()) => {}
                    None => {
                        return Some(refusal(
                            "would set a cookie naming neither `domain` nor `url`".to_string(),
                        ));
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// Destinations an MCP call names, as far as static inspection can
/// tell: the generic target keys every network tool is checked by,
/// plus every literal URL anywhere in the argument tree. MCP
/// argument shapes are server-defined, so a destination can hide
/// under any key (`{"endpoint": "https://…"}`, nested options, a
/// list of URLs); scanning only known keys would gate the honest
/// spelling and wave the rest through. The scan is bounded so a
/// pathological argument tree cannot make the gate the bottleneck.
fn mcp_targets_from_input(input: &Value) -> Vec<String> {
    fn collect(value: &Value, budget: &mut usize, out: &mut Vec<String>) {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        match value {
            Value::String(text) => out.extend(literal_urls_in_code(text)),
            Value::Array(items) => {
                for item in items {
                    collect(item, budget, out);
                }
            }
            Value::Object(map) => {
                for nested in map.values() {
                    collect(nested, budget, out);
                }
            }
            _ => {}
        }
    }
    let mut targets = all_targets_from_input("mcp", input);
    let mut budget = 512usize;
    collect(input, &mut budget, &mut targets);
    targets.sort();
    targets.dedup();
    targets
}

fn malformed_scope_message(tool: &str, reasons: &str) -> String {
    format!(
        "Engagement scope block: `{tool}` is refused because this session's installed \
         scope is malformed ({reasons}). A malformed rule can never match the target the \
         operator meant, so honouring the rest of the policy would silently narrow the \
         allowlist or drop an exclusion; network work is refused fail-closed until the \
         operator re-issues a well-formed scope. Record this denial and continue with \
         local work instead of retrying against this grant."
    )
}

fn opaque_mcp_message(tool: &str) -> String {
    format!(
        "Engagement scope block: `{tool}` is an MCP tool whose arguments name no \
         destination the scope gate can extract, so its egress cannot be verified \
         against the authorized scope. An MCP server runs outside this gate — local \
         stdio included — and can connect anywhere its own code chooses, so an opaque \
         destination is refused in hunt mode rather than assumed in-scope. Route around \
         it: name the literal in-scope URL in the arguments, or use the native network \
         tools (`httpflow`, `webfetch`, `probe`, the scanner tools). Record this denial \
         and continue with in-scope surface instead of retrying opaque MCP spellings."
    )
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
    // Hunt mode arms two guards the network gate below cannot express:
    // trust stores (local files, so the network-only early return
    // would wave writes through) and browser cookie/provider access
    // (which names no destination URL). Both run before that return.
    if let Some(refusal) = trust_store_refusal(ctx, tool, input) {
        return Err(refusal);
    }
    if let Some(refusal) = browser_scope_refusal(tool, input, &policy) {
        return Err(refusal);
    }
    // Only network-capable tools and caller-supplied shell commands are
    // subject to the gate. Local `har` corpus actions send nothing
    // and are exempt per call (see `is_local_har_call`).
    let shell = is_shell_tool(tool);
    let destination_tool = DESTINATION_URL_TOOLS.contains(&tool);
    if !shell && !destination_tool && (!is_network_tool(tool) || is_local_har_call(tool, input)) {
        return Ok(());
    }
    // `har replay` without a `url` override re-sends the stored
    // entry's request: the destination lives in the corpus, not in
    // this input, so target extraction would find nothing and wave
    // the egress through unchecked — the dynamic-target case.
    // Refuse it in a scoped session and name the way out.
    if tool == "har"
        && input
            .get("action")
            .and_then(Value::as_str)
            .is_some_and(|action| action.trim().eq_ignore_ascii_case("replay"))
        && input
            .get("url")
            .and_then(Value::as_str)
            .is_none_or(|url| url.trim().is_empty())
    {
        return Err(
            "Engagement scope block: `har replay` without a `url` would re-send the \
             stored entry's request to a destination this gate cannot extract from \
             the call, so its egress cannot be verified against the authorized \
             scope. Name the entry's URL explicitly in `url` (it overrides the \
             stored URL) so the replay destination is checked, or record this \
             denial and continue with in-scope surface."
                .to_string(),
        );
    }
    // A malformed installed scope refuses network work outright:
    // evaluating targets against it would honour a policy that
    // silently differs from the one the operator declared. Local
    // tools above are unaffected.
    if let Some(reasons) = session_malformed_scope(&ctx.session_id) {
        return Err(malformed_scope_message(tool, &reasons));
    }
    // Script files execute destinations the gate never read. Hunt
    // mode is exactly "a scope policy is installed", which is the
    // state this function is in here; coding sessions returned
    // above and never see the refusal.
    if shell {
        let command = input
            .get("command")
            .and_then(Value::as_str)
            .or_else(|| input.as_str())
            .unwrap_or_default();
        if let Some(refusal) = shell_script_file_refusal(command) {
            return Err(refusal);
        }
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
    } else if is_mcp_tool(tool) {
        // MCP destinations hide under server-defined keys, so the
        // whole argument tree is scanned for literal URLs. A call
        // naming no extractable destination is opaque egress and is
        // refused in hunt mode (see `is_network_tool`).
        let targets = mcp_targets_from_input(input);
        if targets.is_empty() {
            return Err(opaque_mcp_message(tool));
        }
        targets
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
    if let Some(reasons) = session_malformed_scope(session_id) {
        return Err(malformed_scope_message(tool, &reasons));
    }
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
        release_session_slot(&self._session_id);
    }
}

/// Return one session slot and prune the session's state entry when it
/// was created only to hold permit accounting (no policy, grant,
/// malformed-scope record, or cached decisions) and is now idle.
/// Without the prune, tracking in-flight counts for unscoped sessions
/// would leak one map entry per session for the life of the process —
/// the leak `set_session_scope`'s `None` early-return exists to avoid.
/// Reservation and release both run under the write lock, so pruning
/// can never race a concurrent reservation for the same session: that
/// reservation either already incremented `in_flight` (entry not idle)
/// or recreates the entry after the prune.
fn release_session_slot(session_id: &str) {
    if let Ok(mut scopes) = SESSION_SCOPES.write() {
        let prune = match scopes.get_mut(session_id) {
            Some(state) => {
                state.permits.in_flight = state.permits.in_flight.saturating_sub(1);
                state.permits.in_flight == 0
                    && state.policy.is_none()
                    && state.grant.is_none()
                    && state.malformed_scope.is_none()
                    && state.decisions.is_empty()
            }
            None => false,
        };
        if prune {
            scopes.remove(session_id);
        }
    }
}

/// A reserved session slot that returns itself on drop unless disarmed.
///
/// Session-slot reservation happens before the process-slot wait, so a
/// future cancelled during that wait would otherwise leak the session
/// count: the permit that would have released it is never constructed.
/// The guard owns the count until the permit exists.
struct SessionSlotReservation {
    session_id: String,
    armed: bool,
}

impl SessionSlotReservation {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for SessionSlotReservation {
    fn drop(&mut self) {
        if self.armed {
            release_session_slot(&self.session_id);
        }
    }
}

/// The process-wide protective ceiling: one default session budget per
/// live session, at least the largest declared `max_concurrent` (so a
/// session that declared a high limit is not silently cut to the
/// default by the process bound), hard-capped at
/// [`PROCESS_NETWORK_CEILING_MAX`]. Pure, so the scaling rule is
/// testable without touching process state. A permissive declaration
/// raising this ceiling cannot raise any *other* session's fan-out:
/// each session's own ceiling binds it first.
fn process_network_ceiling(live_sessions: usize, largest_declared: usize) -> usize {
    DEFAULT_SESSION_MAX_CONCURRENT
        .saturating_mul(live_sessions.max(1))
        .max(largest_declared)
        .clamp(DEFAULT_SESSION_MAX_CONCURRENT, PROCESS_NETWORK_CEILING_MAX)
}

/// Live-session inputs to [`process_network_ceiling`], read from the
/// session registry: sessions with a policy installed or permits in
/// flight, and the largest declared `max_concurrent` among them.
/// Called after this call's session slot is reserved, so a burst of
/// concurrent first calls already counts its own sessions as live and
/// the ceiling scales ahead of the demand instead of behind it.
fn live_session_ceiling_inputs() -> (usize, usize) {
    let scopes = SESSION_SCOPES.read().unwrap_or_else(|p| p.into_inner());
    let mut live_sessions = 0usize;
    let mut largest_declared = 0usize;
    for state in scopes.values() {
        if state.policy.is_some() || state.permits.in_flight > 0 {
            live_sessions += 1;
        }
        if let Some(policy) = &state.policy {
            largest_declared = largest_declared.max(policy.max_concurrent as usize);
        }
    }
    (live_sessions, largest_declared)
}

/// Acquire a network permit for a tool call, respecting the session's
/// own concurrency ceiling and the process-wide protective ceiling.
///
/// Two ceilings, in order:
///
/// 1. **Per-session**: the session's declared `max_concurrent` (or
///    [`DEFAULT_SESSION_MAX_CONCURRENT`] when undeclared) compared
///    against *that session's* in-flight calls. This is the engagement
///    rule, and it now binds only the session that declared it.
/// 2. **Process-wide**: [`process_network_ceiling`], scaled by live
///    sessions, compared against all in-flight calls. Protective
///    only; it keeps total fan-out bounded without letting one
///    session's declaration throttle or unleash the others.
pub(crate) async fn acquire_network_permit(session_id: &str, tool: &str) -> NetworkPermit {
    let policy = session_scope_policy(session_id);
    let session_max = policy
        .as_ref()
        .map(|p| p.max_concurrent as usize)
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_SESSION_MAX_CONCURRENT);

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

    // Session ceiling first: queued calls hold only their own
    // session's budget while waiting for process room. The reservation
    // guard returns the slot if this future is cancelled during the
    // process-slot wait below.
    let mut reservation =
        acquire_session_slot(session_id, tool, session_max, GLOBAL_SLOT_MAX_WAIT).await;

    let (live_sessions, largest_declared) = live_session_ceiling_inputs();
    let global_max = process_network_ceiling(live_sessions, largest_declared);
    acquire_global_slot(session_id, tool, global_max, GLOBAL_SLOT_MAX_WAIT).await;

    // Both slots are counted exactly once; the permit owns them now.
    reservation.disarm();
    NetworkPermit {
        _session_id: session_id.to_string(),
        _released: false,
    }
}

/// Take one slot on the session's own concurrency budget, waiting up
/// to `max_wait`.
///
/// Mirrors [`acquire_global_slot`]'s invariant at session scope: this
/// returns having incremented the session's `in_flight` **exactly
/// once** on every path, including the give-up path, so admission and
/// accounting stay inseparable. The state entry is created when absent
/// (an unscoped session still has a default ceiling to enforce) and
/// pruned by [`release_session_slot`] when it drains, so unscoped
/// sessions do not accumulate registry entries.
///
/// `max_wait` is a parameter for the same reason as in
/// [`acquire_global_slot`]: the give-up branch must be testable
/// without sleeping out the production wait.
async fn acquire_session_slot(
    session_id: &str,
    tool: &str,
    session_max: usize,
    max_wait: std::time::Duration,
) -> SessionSlotReservation {
    let mut waited = std::time::Duration::ZERO;
    loop {
        {
            let mut scopes = SESSION_SCOPES.write().unwrap_or_else(|p| p.into_inner());
            let state = scopes.entry(session_id.to_string()).or_default();
            if state.permits.in_flight < session_max {
                state.permits.in_flight = state.permits.in_flight.saturating_add(1);
                return SessionSlotReservation {
                    session_id: session_id.to_string(),
                    armed: true,
                };
            }
            if waited >= max_wait {
                // Still saturated after the full wait. As with the
                // process ceiling, refusing would fail a tool the
                // ceiling is only supposed to pace, so admit it — but
                // count it, and say so.
                crate::alphacode_logging::warn(&format!(
                    "session network concurrency ceiling saturated for {max_wait:?}; admitting one extra counted call (session={session_id} tool={tool} in_flight={} session_max={session_max})",
                    state.permits.in_flight
                ));
                state.permits.in_flight = state.permits.in_flight.saturating_add(1);
                return SessionSlotReservation {
                    session_id: session_id.to_string(),
                    armed: true,
                };
            }
        }
        tokio::time::sleep(GLOBAL_SLOT_RETRY_AFTER).await;
        waited += GLOBAL_SLOT_RETRY_AFTER;
    }
}

/// How long a call waits for a global concurrency slot before admitting itself.
const GLOBAL_SLOT_MAX_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Retry spacing while waiting for a global slot.
const GLOBAL_SLOT_RETRY_AFTER: std::time::Duration = std::time::Duration::from_millis(10);

/// Take one slot on the process-wide protective budget, waiting up to `max_wait`.
///
/// The ceiling exists so total network fan-out from this process stays
/// bounded however many sessions/workers are live; each session's own
/// declared ceiling is enforced separately by [`acquire_session_slot`].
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

#[cfg(test)]
mod pass_a_scope_tests {
    use super::*;

    fn ctx_for(session_id: &str) -> ToolContext {
        ToolContext {
            session_id: session_id.to_string(),
            message_id: "m".to_string(),
            tool_call_id: "t".to_string(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: crate::alphacode_tool_core::ToolExecutionMode::Direct,
        }
    }

    fn policy(in_scope: &[&str]) -> ScopePolicy {
        ScopePolicy::from_lists(
            &in_scope.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            &[],
            true,
            &[],
            10,
            5,
        )
    }

    fn bash(id: &str, command: &str) -> Result<(), String> {
        enforce_call(
            &ctx_for(id),
            "bash",
            &serde_json::json!({ "command": command }),
        )
    }

    /// Equals-form spellings used to be skipped whole because the word
    /// starts with `-`: target, list and unknown URL-carrying flags
    /// now extract, while known data flags stay data.
    #[test]
    fn equals_form_flags_are_extracted_not_skipped() {
        for command in [
            "nuclei -u=https://evil.test",
            "curl --url=https://evil.test/",
            "ffuf -u https://evil.test/FUZZ",
            "ffuf -u=https://evil.test/FUZZ",
            "subfinder -d evil.test",
            "subfinder -d=evil.test",
            "httpx --endpoint=https://evil.test/",
            "curl -sSx http://evil.test:8080 https://in-scope.test/",
            "curl -sxhttp://evil.test:8080 https://in-scope.test/",
            // wget's `-x` is a boolean, not a proxy value: the URL
            // operand after it is the destination.
            "wget -x https://evil.test/payload",
            // ssh jump host is the first real connection.
            "ssh -J evil.test user@in-scope.test",
            "ssh -Jevil.test user@in-scope.test",
        ] {
            let targets = shell_network_targets(command, None);
            assert!(
                targets.iter().any(|target| target.contains("evil.test")),
                "equals/attached form must expose its target: {command} -> {targets:?}"
            );
        }
        // Data values in equals form are not destinations: a referer
        // or header naming another host is sent *to* the in-scope
        // destination, not connected to.
        let targets = shell_network_targets(
            "curl --referer=https://evil.test/ --header='Host: evil.test' \
             --origin=https://evil.test https://in-scope.test/",
            None,
        );
        assert_eq!(targets, vec!["https://in-scope.test/".to_string()]);
        // Unknown non-URL equals values name no destination.
        let targets = shell_network_targets("nuclei --threads=8 -u https://in-scope.test", None);
        assert_eq!(targets, vec!["https://in-scope.test".to_string()]);
    }

    #[test]
    fn equals_form_list_file_is_read() {
        let path = std::env::temp_dir().join(format!(
            "alphacode-pass-a-targets-{}.txt",
            std::process::id()
        ));
        std::fs::write(&path, "https://evil.test/\n").expect("write target list");
        let command = format!("httpx -l={}", path.display());
        let targets = shell_network_targets(&command, None);
        let _ = std::fs::remove_file(&path);
        assert_eq!(targets, vec!["https://evil.test/".to_string()]);
    }

    /// `--connect-to` rewrites where an in-scope name actually
    /// connects; the laundered host is scope-checked in both
    /// spellings, and an unparseable value fails closed.
    #[test]
    fn connect_to_laundered_host_is_scope_checked() {
        let id = "pass-a-connect-to";
        set_session_scope(id, Some(policy(&["in-scope.test", "203.0.113.0/24"])));
        for allowed in [
            "curl --connect-to=in-scope.test:443:203.0.113.5:443 https://in-scope.test/",
            "curl --connect-to in-scope.test:443:203.0.113.5:443 https://in-scope.test/",
            "curl --connect-to=::203.0.113.5:443 https://in-scope.test/",
        ] {
            assert!(bash(id, allowed).is_ok(), "expected allowed: {allowed}");
        }
        for denied in [
            "curl --connect-to=in-scope.test:443:evil.test:443 https://in-scope.test/",
            "curl --connect-to in-scope.test:443:evil.test:443 https://in-scope.test/",
            "curl --connect-to=garbage https://in-scope.test/",
            "curl --connect-to=in-scope.test:443:$HOST:443 https://in-scope.test/",
        ] {
            assert!(bash(id, denied).is_err(), "expected denial: {denied}");
        }
        clear_session_scope(id);
    }

    #[test]
    fn resolve_pinned_address_is_scope_checked() {
        let id = "pass-a-resolve";
        set_session_scope(id, Some(policy(&["in-scope.test", "203.0.113.0/24"])));
        for allowed in [
            "curl --resolve=in-scope.test:443:203.0.113.5 https://in-scope.test/",
            "curl --resolve in-scope.test:443:203.0.113.5,203.0.113.6 https://in-scope.test/",
            // Removal form names no address and egresses nowhere new.
            "curl --resolve=-in-scope.test:443 https://in-scope.test/",
        ] {
            assert!(bash(id, allowed).is_ok(), "expected allowed: {allowed}");
        }
        for denied in [
            "curl --resolve=in-scope.test:443:198.51.100.9 https://in-scope.test/",
            "curl --resolve=in-scope.test:443:[2001:db8::1] https://in-scope.test/",
            "curl --resolve=in-scope.test https://in-scope.test/",
        ] {
            assert!(bash(id, denied).is_err(), "expected denial: {denied}");
        }
        clear_session_scope(id);
    }

    /// A proxy is the real first hop: flag, attached, environment
    /// and export spellings are all scope-checked, including a
    /// loopback proxy the operator has not named in scope.
    #[test]
    fn proxy_laundering_is_scope_checked() {
        let id = "pass-a-proxy";
        set_session_scope(id, Some(policy(&["in-scope.test"])));
        for denied in [
            "curl --proxy=http://evil.test:8080 https://in-scope.test/",
            "curl --proxy http://evil.test:8080 https://in-scope.test/",
            "curl -x http://evil.test:8080 https://in-scope.test/",
            "curl -xhttp://evil.test:8080 https://in-scope.test/",
            "curl --socks5 evil.test:1080 https://in-scope.test/",
            "https_proxy=http://evil.test:8080 curl https://in-scope.test/",
            "env https_proxy=http://evil.test:8080 curl https://in-scope.test/",
            "export https_proxy=http://evil.test:8080; curl https://in-scope.test/",
            // Unnamed loopback proxy: refused until the operator
            // names it in scope.
            "curl -x http://127.0.0.1:8080 https://in-scope.test/",
        ] {
            assert!(bash(id, denied).is_err(), "expected denial: {denied}");
        }
        // Empty proxy value disables proxying; a proxy assignment in
        // front of a local program egresses nowhere.
        assert!(bash(id, "curl -x '' https://in-scope.test/").is_ok());
        assert!(bash(id, "https_proxy=http://evil.test:8080 ls").is_ok());
        clear_session_scope(id);

        let id = "pass-a-proxy-named";
        set_session_scope(id, Some(policy(&["in-scope.test", "127.0.0.1"])));
        assert!(bash(id, "curl -x http://127.0.0.1:8080 https://in-scope.test/").is_ok());
        clear_session_scope(id);
    }

    /// Typed-tool `proxy` params are scope-checked like shell proxy
    /// flags: the final destination being in scope does not launder
    /// an unnamed first hop.
    #[test]
    fn typed_tool_proxy_param_is_scope_checked() {
        for (tool, input) in [
            (
                "sqlmap",
                serde_json::json!({"url": "https://in-scope.test/", "proxy": "http://evil.test:8080"}),
            ),
            (
                "corsy",
                serde_json::json!({"url": ["https://in-scope.test/"], "proxy": "evil.test:8080"}),
            ),
            (
                "dalfox",
                serde_json::json!({"target": "https://in-scope.test/", "proxy": "http://127.0.0.1:8080"}),
            ),
            (
                "nikto",
                serde_json::json!({"host": "in-scope.test", "proxy": ["http://evil.test:3128"]}),
            ),
        ] {
            let targets = all_targets_from_input(tool, &input);
            assert!(
                targets
                    .iter()
                    .any(|t| t.contains("evil.test") || t.contains("127.0.0.1")),
                "{tool} proxy must be a scope target: {targets:?}"
            );
            assert!(
                targets.iter().any(|t| t.contains("in-scope.test")),
                "{tool} destination must stay a scope target: {targets:?}"
            );
        }
        // Empty / absent proxy contributes nothing; an unverifiable
        // proxy value fails closed as a dynamic target.
        let targets = all_targets_from_input(
            "sqlmap",
            &serde_json::json!({"url": "https://in-scope.test/", "proxy": ""}),
        );
        assert_eq!(targets, ["https://in-scope.test/"]);
        let targets = all_targets_from_input(
            "sqlmap",
            &serde_json::json!({"url": "https://in-scope.test/", "proxy": {"host": "evil.test"}}),
        );
        assert!(
            targets.iter().any(|t| t == SHELL_DYNAMIC_TARGET),
            "unverifiable proxy must fail closed: {targets:?}"
        );
    }

    /// Inline interpreter code is gated wherever the inline flag
    /// sits among the other flags.
    #[test]
    fn interpreter_inline_flag_position_does_not_bypass() {
        for command in [
            "python3 -u -c 'import requests; requests.get(\"https://evil.test/x\")'",
            "node --no-warnings -e 'fetch(\"https://evil.test/x\")'",
            "php -r 'file_get_contents(\"https://evil.test/x\");'",
        ] {
            let targets = shell_network_targets(command, None);
            assert!(
                targets.iter().any(|target| target.contains("evil.test")),
                "inline code must expose its target: {command} -> {targets:?}"
            );
        }
    }

    /// Script files are refused in hunt mode (scope installed) with
    /// a route-around, and completely unaffected in coding mode.
    #[test]
    fn script_files_refused_in_hunt_mode_only() {
        let id = "pass-a-script-hunt";
        set_session_scope(id, Some(policy(&["in-scope.test"])));
        for denied in [
            "sh hunt.sh",
            "bash scripts/scan.sh",
            "python3 exploit.py",
            "node exploit.js https://in-scope.test",
            "./scan.sh",
            "scripts/run.py",
            "source env.sh",
            ". ./env.sh",
            "sudo python3 exploit.py",
            "env FOO=1 sh hunt.sh",
            "sh -c 'sh inner.sh'",
            "python3 -m http.server 8000",
            "curl -K hunt.conf https://in-scope.test/",
            "curl --config=hunt.conf https://in-scope.test/",
            "python3",
            "powershell -File hunt.ps1",
            "powershell -EncodedCommand aGVsbG8=",
            "node -r ./hook.js -e 'fetch(\"https://in-scope.test\")'",
            "awk -f prog.awk input.txt",
        ] {
            let error = bash(id, denied).expect_err(denied);
            assert!(
                error.contains("not egress-checked") || error.contains("cannot"),
                "{denied}: {error}"
            );
            assert!(
                error.contains("Route around it"),
                "{denied} must carry a route-around: {error}"
            );
        }
        for allowed in [
            "sh -c 'curl https://in-scope.test/'",
            "python3 -c 'print(1 + 1)'",
            "python3 --version",
            "bash --version",
            "cargo test --lib",
            "curl https://in-scope.test/",
            "sh -n hunt.sh",
        ] {
            assert!(bash(id, allowed).is_ok(), "expected allowed: {allowed}");
        }
        clear_session_scope(id);

        // Coding mode: no scope installed, no refusal.
        let coding = "pass-a-script-coding";
        for command in [
            "sh hunt.sh",
            "python3 exploit.py",
            "./build.sh",
            "source env.sh",
            "curl -K hunt.conf https://example.test/",
        ] {
            assert!(
                bash(coding, command).is_ok(),
                "coding mode must be unaffected: {command}"
            );
        }
    }

    #[test]
    fn malformed_scope_entries_are_rejected_loudly() {
        for entry in [
            "",
            "exa mple.test",
            "203.0.113.0/33",
            "999.1.1.1",
            "example.test/api",
            "example.test:8080",
            "*.example.test:8080",
            "*",
            "https://",
            "ftp://example.test",
            "https://user:pass@example.test/",
            ".example.test",
            "*.exa mple.test",
        ] {
            assert!(
                validate_scope_entry(entry).is_err(),
                "malformed entry must be rejected: {entry:?}"
            );
        }
        // IPv6 CIDR is explicitly rejected, never silently dropped.
        for entry in ["2001:db8::/32", "[2001:db8::]/32"] {
            let error = validate_scope_entry(entry).expect_err(entry);
            assert!(error.contains("IPv6 CIDR"), "{entry}: {error}");
        }
        for entry in [
            "example.test",
            "*.example.test",
            "=api.example.test",
            "host:api.example.test",
            "203.0.113.5",
            "203.0.113.0/24",
            "::1",
            "[::1]",
            "https://api.example.test/v1",
            "localhost",
        ] {
            assert!(
                validate_scope_entry(entry).is_ok(),
                "well-formed entry must validate: {entry:?}"
            );
        }
        // One malformed entry refuses the whole policy.
        let checked = policy_from_lists_checked(
            &["example.test".to_string(), "2001:db8::/32".to_string()],
            &[],
            true,
            &[],
            10,
            5,
        );
        assert!(checked.is_err());
        let checked = policy_from_lists_checked(
            &[
                "*.example.test".to_string(),
                "203.0.113.0/24".to_string(),
                "https://api.example.test/v1".to_string(),
                "::1".to_string(),
            ],
            &["admin.example.test".to_string()],
            true,
            &[],
            10,
            5,
        )
        .expect("well-formed lists build a policy");
        assert_eq!(checked.in_scope.len(), 4);
        assert!(checked.fail_closed);
    }

    /// A policy that arrives already parsed with a garbage pattern
    /// refuses network work fail-closed instead of silently
    /// narrowing; local tools and a well-formed replacement are
    /// unaffected.
    #[test]
    fn malformed_installed_scope_fails_closed() {
        let id = "pass-a-malformed-install";
        for pattern in [
            ScopePattern::Domain("exa mple.test".to_string()),
            ScopePattern::UrlPrefix("https://".to_string()),
            ScopePattern::Ipv4Cidr {
                network: 0,
                prefix: 33,
            },
        ] {
            set_session_scope(
                id,
                Some(ScopePolicy {
                    in_scope: vec![pattern],
                    fail_closed: true,
                    ..ScopePolicy::default()
                }),
            );
            assert!(session_malformed_scope(id).is_some());
            let error = enforce_call(
                &ctx_for(id),
                "webfetch",
                &serde_json::json!({ "url": "https://in-scope.test/" }),
            )
            .expect_err("malformed scope must refuse network work");
            assert!(error.contains("malformed"), "{error}");
            assert!(
                enforce_call(
                    &ctx_for(id),
                    "read",
                    &serde_json::json!({ "file_path": "notes.md" })
                )
                .is_ok(),
                "local tools stay available under a malformed scope"
            );
            assert!(!is_user_directed(id, "https://in-scope.test/"));
        }
        // A well-formed replacement clears the refusal.
        set_session_scope(id, Some(policy(&["in-scope.test"])));
        assert!(session_malformed_scope(id).is_none());
        assert!(
            enforce_call(
                &ctx_for(id),
                "webfetch",
                &serde_json::json!({ "url": "https://in-scope.test/" })
            )
            .is_ok()
        );
        clear_session_scope(id);
    }

    /// MCP tools are network-classified: in hunt mode an opaque
    /// call is refused, a call naming an in-scope destination
    /// (under any key) passes, and an out-of-scope destination is
    /// denied. Coding mode is unaffected.
    #[test]
    fn mcp_tools_are_network_classified_and_gated() {
        assert!(is_network_tool("mcp__filesystem__read"));
        assert!(is_mcp_tool("mcp__github__create_issue"));
        assert!(!is_network_tool("mcp"));

        let id = "pass-a-mcp-hunt";
        set_session_scope(id, Some(policy(&["in-scope.test"])));
        let opaque = enforce_call(
            &ctx_for(id),
            "mcp__filesystem__read",
            &serde_json::json!({ "path": "notes.md" }),
        )
        .expect_err("opaque MCP call must be refused in hunt mode");
        assert!(opaque.contains("Route around it"), "{opaque}");
        assert!(
            enforce_call(
                &ctx_for(id),
                "mcp__fetch__get",
                &serde_json::json!({ "options": { "endpoint": "https://in-scope.test/x" } })
            )
            .is_ok()
        );
        assert!(
            enforce_call(
                &ctx_for(id),
                "mcp__fetch__get",
                &serde_json::json!({ "url": "https://evil.test/x" })
            )
            .is_err()
        );
        clear_session_scope(id);

        assert!(
            enforce_call(
                &ctx_for("pass-a-mcp-coding"),
                "mcp__filesystem__read",
                &serde_json::json!({ "path": "notes.md" })
            )
            .is_ok(),
            "coding mode must be unaffected"
        );
    }
}
