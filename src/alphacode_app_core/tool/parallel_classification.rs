//! Input-based parallel classification for the hunt arsenal.
//!
//! The trait default ([`ToolExecutionClass::Mutating`]) is deliberately
//! conservative, and until now almost every network/recon tool inherited
//! it: `httpflow`, `probe`, raw `http`, and every scanner/recon wrapper
//! ran strictly serially in native parallel batches and in `batch`, even
//! for a plain GET or a passive subdomain enumeration. Breadth work —
//! the shape a recon sweep actually has — paid full serial latency.
//!
//! This module is the central, input-aware upgrade the registry applies
//! on top of a tool's declared class. It lives here rather than in each
//! tool so the table is reviewable in one place and a new wrapper cannot
//! silently opt itself into concurrency: only the named tools, only for
//! the named inputs, are upgraded. Everything else — unknown tools,
//! unknown actions, unknown modes — keeps the declared class, which for
//! unclassified tools is `Mutating` (serial).
//!
//! Rules that keep the upgrade honest:
//!
//! * **Upgrade only.** The caller applies this only when the declared
//!   class is `Mutating`; a tool that declared `ExternalEffect` or
//!   `Exclusive` for an input is never overridden here.
//! * **Method/action decides.** GET/HEAD requests and read-only
//!   recon/probe actions are parallel-safe. POST/PUT/PATCH/DELETE, a
//!   request body, GraphQL (POST), and race batches stay serial.
//! * **Session state decides.** Actions that write cookie/auth state
//!   (`set_auth`, `import_cookies`, `clear_session`), read it back in a
//!   way that races concurrent jar updates (`show_cookies`), or mint a
//!   session-bound token (`get_csrf`) stay serial, so a parallel run can
//!   never reorder a session transition against the requests around it.
//!   A GET that merely *carries* the session and may store a refreshed
//!   cookie is parallel-safe: the jar is lock-protected, and calls the
//!   model batches together are declared independent.
//! * **Local writes decide.** A wrapper asked to write an output file
//!   (or append, for `anew`) stays serial: two concurrent calls naming
//!   the same path would race on disk even though the scan itself reads.
//! * **Payload sweeps stay serial.** `dalfox`, `corsy`, `crlfuzz`,
//!   `meg`, and `sqlmap` send attacker-shaped payload sets (and some
//!   fire found-action callbacks); interleaving two sweeps makes the
//!   differential evidence unreadable, the same reason the orchestrator
//!   host-excludes `ActiveProbe` tasks. `ffuf` is the exception: a
//!   GET/no-body `ffuf` run is directory discovery, indistinguishable
//!   from `gobuster`/`feroxbuster`, so it classifies with them; a
//!   body-carrying or non-GET `ffuf` stays serial.
//! * **Parallel is not ungated.** Classification only changes
//!   scheduling. Every call still passes the registry funnel: scope
//!   enforcement, network pacing/permits, engagement reserve/observe,
//!   and proof gates run per call exactly as they do serially.
//!
//! `ReadOnly` also feeds the within-turn repetition cache (an identical
//! repeat is served from the recorded result). That is sound for the
//! inputs upgraded here — an identical GET/scan repeat in the same turn
//! is the waste that cache exists to cut, and any intervening mutating
//! call invalidates it — and it is why `get_csrf`/`show_cookies` are
//! excluded: serving a stale CSRF token or cookie view from cache would
//! be a correctness bug, not a saving.

use serde_json::Value;

use super::ToolExecutionClass;

/// Passive/local recon: no target traffic, or a local list transform.
/// `output`/`append` escalations are applied generically below.
const PASSIVE_RECON: &[&str] = &[
    "subfinder",
    "amass",
    "assetfinder",
    "gau",
    "waybackurls",
    "dnsx",
    "unfurl",
    "gf",
    "qsreplace",
    "anew",
    "kxss",
];

/// Read-only request generators: GET probing, crawling, directory
/// discovery, banner/port probing. Mirrors the orchestrator's
/// `ReadOnlyProbe` set (`bugbounty_orchestrator::tool_effect`), minus
/// `recon_js`, which already declares `ReadOnly` itself.
const READ_ONLY_SCANNERS: &[&str] = &[
    "httpx",
    "httprobe",
    "katana",
    "gospider",
    "hakrawler",
    "cariddi",
    "feroxbuster",
    "gobuster",
    "nikto",
    "nuclei",
    "naabu",
    "nmap",
    "ctf_web_recon",
];

/// `probe` actions that send only GETs. `graphql_introspect` is the one
/// POST action and stays serial under the POST rule, even though
/// introspection is semantically a read.
const READ_ONLY_PROBE_ACTIONS: &[&str] = &[
    "decoy_check",
    "cors_check",
    "cookie_flags",
    "host_header",
    "security_headers",
    "takeover_fingerprint",
    "storage_listing",
];

/// Classify one concrete call by tool name and input.
///
/// Returns `Some(ReadOnly)` only for an allowlisted read-only input;
/// `None` means "no upgrade — keep the declared class". `resolved_action`
/// is the action recovered from a flattened tool name (`probe.cors_check`)
/// that execution would inject when the input carries no `action` itself;
/// an explicit input action wins, mirroring execution.
/// Pure/local read actions on otherwise-mutating tools. Checked before
/// the generic escalations because these tools use `query` for a search
/// string, which the body heuristic would misread as a GraphQL POST.
/// Poll/status actions (`bg`, `oob`) and clipboard reads are excluded:
/// `ReadOnly` feeds the repetition cache, and serving a stale poll or
/// clipboard view would be a correctness bug. Investigation state reads
/// are excluded too — they must not race a same-batch ledger write.
const READ_ONLY_TOOL_ACTIONS: &[(&str, &[&str])] = &[
    ("jwt", &["decode"]),
    // HAR corpus reads are local; `search` carries its needle in
    // `query`, which the body heuristic would misread as a POST.
    // record/replay stay serial, as do ws connects and every
    // graphql action (POST probes, introspection included — the
    // same rule as probe's graphql_introspect).
    ("har", &["list", "search"]),
    ("memory", &["recall", "search", "list", "related"]),
    ("cron", &["list"]),
    (
        "gmail",
        &["search", "read", "list", "threads", "thread", "labels"],
    ),
];

pub(crate) fn input_parallel_class(
    tool: &str,
    input: &Value,
    resolved_action: Option<&str>,
) -> Option<ToolExecutionClass> {
    if let Some((_, actions)) = READ_ONLY_TOOL_ACTIONS
        .iter()
        .find(|(name, _)| *name == tool)
        && action_field(input, resolved_action).is_some_and(|a| actions.contains(&a))
        && !["output", "output_file", "outfile"]
            .iter()
            .any(|key| string_field(input, key).is_some_and(|path| !path.trim().is_empty()))
    {
        return Some(ToolExecutionClass::ReadOnly);
    }
    // Generic escalations first: they apply to every wrapper below and
    // can only keep a call serial, never make one parallel.
    if escalates_to_serial(input) {
        return None;
    }
    let read_only = match tool {
        "httpflow" => httpflow_is_read_only(input, resolved_action),
        // Raw wire tool. The method is sent verbatim, and HTTP methods
        // are case-sensitive, so only the exact tokens count; a
        // lowercase `get` is a different method on the wire and stays
        // serial. Absent method defaults to GET in the tool.
        "http" => {
            matches!(string_field(input, "method"), None | Some("GET" | "HEAD"))
                && !has_request_body(input)
        }
        "probe" => action_field(input, resolved_action)
            .is_some_and(|action| READ_ONLY_PROBE_ACTIONS.contains(&action)),
        // Browser/auto modes drive the shared browser bridge; only the
        // plain HTTP fetch modes are independent per call. Absent mode
        // defaults to `auto` in the tool, so it stays serial.
        "scrapling" => matches!(string_field(input, "mode"), Some("http" | "adaptive")),
        // GET/no-body discovery fuzzing; see module docs.
        "ffuf" => method_is_read_only(input) && !has_request_body(input),
        "gobuster" => matches!(
            string_field(input, "mode"),
            None | Some("dir" | "dns" | "vhost" | "fuzz")
        ),
        // NSE scripts can brute-force and write; a plain port/service
        // scan cannot.
        "nmap" => string_field(input, "script").is_none_or(|script| script.trim().is_empty()),
        _ if PASSIVE_RECON.contains(&tool) || READ_ONLY_SCANNERS.contains(&tool) => true,
        // Unknown tool, payload sweep, or anything uncharacterised:
        // serial, exactly as before.
        _ => false,
    };
    read_only.then_some(ToolExecutionClass::ReadOnly)
}

/// `httpflow` action/method table. The tool uppercases the method and
/// defaults a bare `{url}` call to `request`, so classification mirrors
/// that; an unknown method token actually falls back to GET in the
/// tool, but unknown stays serial here — the classifier does not
/// upgrade on the strength of a fallback.
fn httpflow_is_read_only(input: &Value, resolved_action: Option<&str>) -> bool {
    // A bare `{url}` (no action anywhere) is a `request` in the tool.
    let action = action_field(input, resolved_action).unwrap_or("request");
    match action {
        "request" => method_is_read_only(input) && !has_request_body(input),
        // Internally GET-only; the tool itself rejects a body, custom
        // headers, or a non-GET method. Mirror that here so a call the
        // tool would refuse is not scheduled as a read either.
        "compare_actors" => {
            method_is_read_only(input)
                && !has_request_body(input)
                && input
                    .get("headers")
                    .is_none_or(|headers| headers.as_object().is_some_and(|map| map.is_empty()))
        }
        // Offline diff of supplied captures; sends nothing.
        "compare_preview" => true,
        // graphql (POST), race (concurrency test + cookie merge),
        // get_csrf / show_cookies (session-state read/write), and the
        // session writers clear_session / set_auth / import_cookies.
        _ => false,
    }
}

/// Escalations shared by every wrapper: an explicitly destructive mode,
/// a local output-file write, an append, a string `method` that is not
/// GET/HEAD, or a request body under any of its common field names.
///
/// `method` is only read when it is a string: `httpx`/`httprobe` use a
/// boolean `method` field ("extract the response method"), which must
/// not serialise them.
fn escalates_to_serial(input: &Value) -> bool {
    if input.get("destructive").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    if input.get("append").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    for key in ["output", "output_file", "outfile"] {
        if string_field(input, key).is_some_and(|path| !path.trim().is_empty()) {
            return true;
        }
    }
    if let Some(method) = string_field(input, "method")
        && !matches!(method.trim().to_ascii_uppercase().as_str(), "GET" | "HEAD")
    {
        return true;
    }
    has_request_body(input)
}

/// A body under any field name the hunt tools use. Empty strings and
/// empty arrays/objects carry nothing and do not escalate; a present
/// non-empty `query`/`variables` pair is the GraphQL POST shape.
fn has_request_body(input: &Value) -> bool {
    ["body", "body_base64", "data", "multipart", "query"]
        .iter()
        .any(|key| match input.get(key) {
            None | Some(Value::Null) => false,
            Some(Value::String(text)) => !text.is_empty(),
            Some(Value::Array(items)) => !items.is_empty(),
            Some(Value::Object(map)) => !map.is_empty(),
            Some(_) => true,
        })
}

/// Absent method means the tool's GET default; otherwise GET/HEAD in
/// any case (the managed clients uppercase before sending). The raw
/// `http` tool does not use this — see its exact-token rule above.
fn method_is_read_only(input: &Value) -> bool {
    match string_field(input, "method") {
        None => true,
        Some(method) => matches!(method.trim().to_ascii_uppercase().as_str(), "GET" | "HEAD"),
    }
}

fn string_field<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

/// The effective action: the input's own `action` when present and
/// non-empty (execution uses it as-is), else the action recovered from
/// the tool name. Trimmed, mirroring `httpflow`'s own handling; action
/// names themselves are exact, so an unknown or differently-cased
/// action classifies serial.
fn action_field<'a>(input: &'a Value, resolved_action: Option<&'a str>) -> Option<&'a str> {
    string_field(input, "action")
        .map(str::trim)
        .filter(|action| !action.is_empty())
        .or(resolved_action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn class(tool: &str, input: Value) -> Option<ToolExecutionClass> {
        input_parallel_class(tool, &input, None)
    }

    #[test]
    fn httpflow_get_and_head_requests_are_parallel_safe() {
        for input in [
            json!({"url": "https://in-scope.test/"}),
            json!({"action": "request", "url": "https://in-scope.test/", "method": "GET"}),
            json!({"action": "request", "url": "https://in-scope.test/", "method": "head"}),
            // Carrying an established session is still a read.
            json!({"action": "request", "url": "https://in-scope.test/me", "session": "actor-a"}),
            json!({"action": "compare_preview", "preview_comparison": {}}),
            json!({"action": "compare_actors", "url": "https://in-scope.test/o/1",
                   "missing_url": "https://in-scope.test/o/0",
                   "actor_a": "a", "actor_b": "b"}),
        ] {
            assert_eq!(
                class("httpflow", input.clone()),
                Some(ToolExecutionClass::ReadOnly),
                "{input}"
            );
        }
    }

    #[test]
    fn httpflow_mutating_and_session_actions_stay_serial() {
        for input in [
            json!({"action": "request", "url": "https://in-scope.test/", "method": "POST"}),
            json!({"action": "request", "url": "https://in-scope.test/", "method": "DELETE"}),
            // A body on a GET is not a plain read.
            json!({"action": "request", "url": "https://in-scope.test/", "method": "GET",
                   "body": "a=1"}),
            json!({"action": "request", "url": "https://in-scope.test/", "method": "GET",
                   "multipart": [{"name": "f", "value": "v"}]}),
            // Unknown method token: serial even though the tool would
            // fall back to GET.
            json!({"action": "request", "url": "https://in-scope.test/", "method": "FETCH"}),
            json!({"action": "graphql", "url": "https://in-scope.test/graphql",
                   "query": "{ me { id } }"}),
            json!({"action": "race", "url": "https://in-scope.test/", "method": "GET"}),
            json!({"action": "get_csrf", "url": "https://in-scope.test/login"}),
            json!({"action": "show_cookies", "session": "actor-a"}),
            json!({"action": "clear_session", "session": "actor-a"}),
            json!({"action": "set_auth", "url": "https://in-scope.test/", "auth_token": "x"}),
            json!({"action": "import_cookies", "url": "https://in-scope.test/",
                   "cookie_header": "a=1"}),
            json!({"action": "compare_actors", "url": "https://in-scope.test/o/1",
                   "method": "POST"}),
            json!({"action": "unknown_action", "url": "https://in-scope.test/"}),
        ] {
            assert_eq!(class("httpflow", input.clone()), None, "{input}");
        }
    }

    #[test]
    fn raw_http_requires_exact_read_only_method_token() {
        assert_eq!(
            class("http", json!({"url": "https://in-scope.test/"})),
            Some(ToolExecutionClass::ReadOnly)
        );
        assert_eq!(
            class(
                "http",
                json!({"url": "https://in-scope.test/", "method": "HEAD"})
            ),
            Some(ToolExecutionClass::ReadOnly)
        );
        for input in [
            json!({"url": "https://in-scope.test/", "method": "get"}),
            json!({"url": "https://in-scope.test/", "method": "POST", "body": "a=1"}),
            json!({"url": "https://in-scope.test/", "method": "GET", "body_base64": "YQ=="}),
            json!({"url": "https://in-scope.test/", "method": "GET",
                   "multipart": [{"name": "f", "value": "v"}]}),
        ] {
            assert_eq!(class("http", input.clone()), None, "{input}");
        }
    }

    #[test]
    fn probe_get_actions_are_parallel_safe_and_graphql_is_not() {
        for action in READ_ONLY_PROBE_ACTIONS {
            assert_eq!(
                class(
                    "probe",
                    json!({"action": action, "url": "https://in-scope.test/"})
                ),
                Some(ToolExecutionClass::ReadOnly),
                "{action}"
            );
        }
        assert_eq!(
            class(
                "probe",
                json!({"action": "graphql_introspect", "url": "https://in-scope.test/graphql"})
            ),
            None,
            "the one POST probe action stays serial"
        );
        assert_eq!(
            class(
                "probe",
                json!({"action": "made_up", "url": "https://in-scope.test/"})
            ),
            None
        );
        // Action recovered from a flattened tool name classifies the
        // same as an explicit one; an explicit action wins over it.
        assert_eq!(
            input_parallel_class(
                "probe",
                &json!({"url": "https://in-scope.test/"}),
                Some("cors_check")
            ),
            Some(ToolExecutionClass::ReadOnly)
        );
        assert_eq!(
            input_parallel_class(
                "probe",
                &json!({"action": "graphql_introspect", "url": "https://in-scope.test/"}),
                Some("cors_check")
            ),
            None
        );
    }

    #[test]
    fn passive_and_read_only_scanners_are_parallel_safe() {
        for tool in PASSIVE_RECON.iter().chain(READ_ONLY_SCANNERS) {
            assert_eq!(
                class(
                    tool,
                    json!({"url": "https://in-scope.test/", "domain": "in-scope.test"})
                ),
                Some(ToolExecutionClass::ReadOnly),
                "{tool}"
            );
        }
        // Boolean `method` (httpx: extract response method) is not an
        // HTTP method and must not serialise the tool.
        assert_eq!(
            class(
                "httpx",
                json!({"url": "https://in-scope.test/", "method": true})
            ),
            Some(ToolExecutionClass::ReadOnly)
        );
        assert_eq!(
            class("ctf_web_recon", json!({"url": "https://in-scope.test/"})),
            Some(ToolExecutionClass::ReadOnly)
        );
    }

    #[test]
    fn scanner_escalations_stay_serial() {
        for (tool, input) in [
            // Local output-file writes race on disk.
            (
                "httprobe",
                json!({"input": "hosts.txt", "output": "live.txt"}),
            ),
            ("anew", json!({"input": "urls.txt", "output": "merged.txt"})),
            ("anew", json!({"input": "urls.txt", "append": true})),
            (
                "gf",
                json!({"pattern": "xss", "input": "urls.txt", "output": "hits.txt"}),
            ),
            // Explicit destructive mode / non-GET method / body.
            (
                "nuclei",
                json!({"target": ["https://in-scope.test/"], "destructive": true}),
            ),
            (
                "katana",
                json!({"url": "https://in-scope.test/", "method": "POST"}),
            ),
            // NSE scripts and unknown gobuster modes are uncharacterised.
            (
                "nmap",
                json!({"target": "in-scope.test", "script": "http-enum"}),
            ),
            (
                "gobuster",
                json!({"url": "https://in-scope.test/", "mode": "s3"}),
            ),
        ] {
            assert_eq!(class(tool, input.clone()), None, "{tool} {input}");
        }
        // The same tools without the escalation classify parallel.
        assert_eq!(
            class("nmap", json!({"target": "in-scope.test", "script": ""})),
            Some(ToolExecutionClass::ReadOnly)
        );
        assert_eq!(
            class(
                "gobuster",
                json!({"url": "https://in-scope.test/", "mode": "dns"})
            ),
            Some(ToolExecutionClass::ReadOnly)
        );
    }

    #[test]
    fn ffuf_discovery_is_parallel_and_body_fuzzing_is_not() {
        assert_eq!(
            class(
                "ffuf",
                json!({"url": "https://in-scope.test/FUZZ", "rate_limit": 5})
            ),
            Some(ToolExecutionClass::ReadOnly)
        );
        assert_eq!(
            class(
                "ffuf",
                json!({"url": "https://in-scope.test/FUZZ", "method": "GET", "rate_limit": 5})
            ),
            Some(ToolExecutionClass::ReadOnly)
        );
        for input in [
            json!({"url": "https://in-scope.test/login", "method": "POST",
                   "data": "u=FUZZ", "rate_limit": 5}),
            json!({"url": "https://in-scope.test/login", "method": "GET",
                   "data": "u=FUZZ", "rate_limit": 5}),
        ] {
            assert_eq!(class("ffuf", input.clone()), None, "{input}");
        }
    }

    #[test]
    fn payload_sweeps_and_unknown_tools_stay_serial() {
        for tool in ["dalfox", "corsy", "crlfuzz", "meg", "sqlmap"] {
            assert_eq!(
                class(
                    tool,
                    json!({"url": "https://in-scope.test/?q=1", "method": "GET"})
                ),
                None,
                "{tool} is a payload sweep and stays serial"
            );
        }
        assert_eq!(class("some_future_scanner", json!({})), None);
        assert_eq!(class("bash", json!({"command": "ls"})), None);
        assert_eq!(
            class("write", json!({"file_path": "x", "content": "y"})),
            None
        );
    }

    #[test]
    fn scrapling_only_plain_http_modes_are_parallel_safe() {
        for mode in ["http", "adaptive"] {
            assert_eq!(
                class(
                    "scrapling",
                    json!({"url": "https://in-scope.test/", "mode": mode})
                ),
                Some(ToolExecutionClass::ReadOnly),
                "{mode}"
            );
        }
        for input in [
            json!({"url": "https://in-scope.test/"}),
            json!({"url": "https://in-scope.test/", "mode": "auto"}),
            json!({"url": "https://in-scope.test/", "mode": "browser"}),
        ] {
            assert_eq!(class("scrapling", input.clone()), None, "{input}");
        }
    }
    #[test]
    fn pure_read_actions_are_parallel_safe_despite_query_field() {
        for (tool, action) in [
            ("jwt", "decode"),
            ("memory", "recall"),
            ("memory", "search"),
            ("memory", "list"),
            ("memory", "related"),
            ("cron", "list"),
            ("gmail", "search"),
            ("gmail", "read"),
            ("har", "list"),
            ("har", "search"),
        ] {
            assert_eq!(
                class(tool, json!({"action": action, "query": "x"})),
                Some(ToolExecutionClass::ReadOnly),
                "{tool} {action}"
            );
        }
        // Mutating/poll actions stay serial (repetition-cache soundness).
        for (tool, action) in [
            ("jwt", "forge"),
            ("jwt", "crack"),
            ("memory", "remember"),
            ("memory", "forget"),
            ("cron", "delete"),
            ("gmail", "send"),
            ("bg", "status"),
            ("oob", "poll"),
            ("oob", "start_dns"),
            ("har", "record"),
            ("har", "replay"),
            ("graphql", "introspect"),
            ("graphql", "query"),
            ("investigation", "status"),
        ] {
            assert_eq!(
                class(tool, json!({"action": action})),
                None,
                "{tool} {action}"
            );
        }
        // A ws connect/send session is never a parallel read.
        assert_eq!(
            class("ws", json!({"url": "wss://in-scope.test/socket"})),
            None
        );
    }
}
