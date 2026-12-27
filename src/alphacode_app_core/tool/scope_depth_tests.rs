//! Depth tests for scope containment: host matching boundaries,
//! wildcard edges, scheme/port rules, and fail-closed behaviour on
//! garbage, exercised through the public/`pub(crate)` scope API and
//! the pure `scope_gate` decision function it wires in.
//!
//! These complement `tool/scope/tests.rs` (gate wiring, permits,
//! shell extraction) by pinning the matching algebra itself: a rule
//! must never cover a host it does not name, exclusions always win,
//! and anything unparseable refuses rather than widening.

use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;

use super::scope::{
    ScopeGrant, all_targets_from_input, check_redirect, clear_session_scope, enforce_call,
    is_mcp_tool, is_network_tool, is_shell_tool, is_user_directed, policy_from_lists_checked,
    restore_session_scope, session_malformed_scope, session_scope_grant, session_scope_policy,
    set_session_scope, set_session_scope_with_grant, shell_network_targets, validate_scope_entry,
};
use crate::alphacode_security_core::scope_gate::{
    ScopeDecision, ScopePattern, ScopePolicy, decide, grant_warnings, mismatch_hint, normalize_host,
};
use crate::tool::ToolContext;

static SESSION_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn unique_session(slug: &str) -> String {
    let n = SESSION_COUNTER.fetch_add(1, Ordering::SeqCst);
    format!("scope-depth-{slug}-{}-{n}", std::process::id())
}

fn policy(in_scope: &[&str], out_of_scope: &[&str], enforce: bool) -> ScopePolicy {
    policy_from_lists_checked(
        &in_scope.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        &out_of_scope
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>(),
        enforce,
        &[],
        10,
        5,
    )
    .expect("test policy must validate")
}

fn allowed(policy: &ScopePolicy, target: &str) -> bool {
    matches!(decide(policy, target), ScopeDecision::Allowed { .. })
}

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

// ---------------------------------------------------------------------------
// Entry validation: canonical forms in, widening forms refused
// ---------------------------------------------------------------------------

#[test]
fn validate_accepts_canonical_forms() {
    assert_eq!(
        validate_scope_entry("example.com").unwrap(),
        ScopePattern::Domain("example.com".to_string())
    );
    assert_eq!(
        validate_scope_entry("=app.example.com").unwrap(),
        ScopePattern::Host("app.example.com".to_string())
    );
    assert_eq!(
        validate_scope_entry("host:app.example.com").unwrap(),
        ScopePattern::Host("app.example.com".to_string())
    );
    assert_eq!(
        validate_scope_entry("*.example.com").unwrap(),
        ScopePattern::SubdomainsOf("example.com".to_string())
    );
    assert!(matches!(
        validate_scope_entry("203.0.113.7").unwrap(),
        ScopePattern::Ip(_)
    ));
    assert!(matches!(
        validate_scope_entry("2001:db8::1").unwrap(),
        ScopePattern::Ip(_)
    ));
    assert!(matches!(
        validate_scope_entry("203.0.113.0/24").unwrap(),
        ScopePattern::Ipv4Cidr { prefix: 24, .. }
    ));
    for entry in [
        "https://app.example.com/api",
        "http://app.example.com:8080/api",
        "ws://app.example.com/socket",
        "wss://app.example.com/socket",
        "https://app.example.com/api?key=1",
        "localhost",
        "[2001:db8::1]",
    ] {
        assert!(validate_scope_entry(entry).is_ok(), "{entry}");
    }
}

#[test]
fn validate_rejects_garbage() {
    let long_label = format!("{}.example.com", "a".repeat(64));
    let long_host = format!("{}.com", "a.".repeat(130));
    for entry in [
        "",
        "   ",
        "exa mple.com",
        "example.com\n.evil.com",
        "exam\tple.com",
        "-bad.example.com",
        "bad-.example.com",
        "a..example.com",
        ".example.com",
        "999.1.1.1",
        "host:",
        "=",
        "https://",
        "203.0.113.0/33",
        "203.0.113.0/-1",
        long_label.as_str(),
        long_host.as_str(),
    ] {
        assert!(validate_scope_entry(entry).is_err(), "{entry:?}");
    }
}

#[test]
fn validate_rejects_widening_forms() {
    // Each of these would silently widen if the gate extracted a host
    // from it: path/port/userinfo discarded, wildcard generalized,
    // credentials or fragments treated as scope.
    for entry in [
        "example.com/api",
        "example.com:8080",
        "user@example.com",
        "*",
        "*example.com",
        "app.*.example.com",
        "*.example.com:8080",
        "*.example.com/path",
        "=app.example.com:8080",
        "=app.example.com/path",
        "https://user:secret@app.example.com/",
        "https://app.example.com/#frag",
        "ftp://app.example.com/",
        "file:///etc/passwd",
    ] {
        let err = validate_scope_entry(entry).unwrap_err();
        assert!(err.contains("refusing the whole scope"), "{entry}: {err}");
    }
    // IPv6 CIDR is refused explicitly, never dropped to one address.
    let err = validate_scope_entry("2001:db8::/32").unwrap_err();
    assert!(err.contains("IPv6 CIDR"), "{err}");
}

#[test]
fn validate_normalizes_case_trailing_dot_and_underscore() {
    assert_eq!(
        validate_scope_entry("EXAMPLE.COM").unwrap(),
        ScopePattern::Domain("example.com".to_string())
    );
    assert_eq!(
        validate_scope_entry("example.com.").unwrap(),
        ScopePattern::Domain("example.com".to_string())
    );
    assert_eq!(
        validate_scope_entry("=APP.EXAMPLE.COM").unwrap(),
        ScopePattern::Host("app.example.com".to_string())
    );
    assert_eq!(
        validate_scope_entry("*.EXAMPLE.COM").unwrap(),
        ScopePattern::SubdomainsOf("example.com".to_string())
    );
    assert_eq!(
        validate_scope_entry("HOST:app.example.com").unwrap(),
        ScopePattern::Host("app.example.com".to_string())
    );
    // Underscores occur in real program scopes and are tolerated by
    // the scope validator (the instruction parser is stricter).
    assert!(validate_scope_entry("_dmarc.example.com").is_ok());
    assert!(validate_scope_entry("  example.com  ").is_ok());
}

#[test]
fn policy_checked_refuses_any_bad_entry() {
    // One bad in-scope entry refuses the whole policy and is named.
    let err = policy_from_lists_checked(
        &["example.com".to_string(), "exa mple.com".to_string()],
        &[],
        true,
        &[],
        5,
        4,
    )
    .unwrap_err();
    assert!(err.contains("exa mple.com"), "{err}");
    // A bad exclusion refuses too: it must never be silently dropped.
    let err = policy_from_lists_checked(
        &["example.com".to_string()],
        &["app.*.example.com".to_string()],
        true,
        &[],
        5,
        4,
    )
    .unwrap_err();
    assert!(err.contains("app.*.example.com"), "{err}");
    // Every bad entry is named, not just the first.
    let err = policy_from_lists_checked(
        &["exa mple.com".to_string(), "also bad.com".to_string()],
        &[],
        true,
        &[],
        5,
        4,
    )
    .unwrap_err();
    assert!(err.contains("exa mple.com"), "{err}");
    assert!(err.contains("also bad.com"), "{err}");
}

#[test]
fn policy_checked_carries_knobs_and_fail_closed_normalization() {
    let checked = policy_from_lists_checked(
        &["example.com".to_string()],
        &["admin.example.com".to_string()],
        true,
        &["dos".to_string()],
        3,
        2,
    )
    .unwrap();
    assert!(checked.fail_closed);
    assert_eq!(checked.excluded_vuln_classes, vec!["dos"]);
    assert_eq!(checked.max_rate_rps, 3);
    assert_eq!(checked.max_concurrent, 2);
    assert_eq!(checked.in_scope.len(), 1);
    assert_eq!(checked.out_of_scope.len(), 1);
    // Enforcement without an allowlist is not fail-closed: there is
    // nothing to fail closed against, only exclusions apply.
    let denylist = policy(&[], &["admin.example.com"], true);
    assert!(!denylist.fail_closed);
    let open = policy(&["example.com"], &[], false);
    assert!(!open.fail_closed);
}

// ---------------------------------------------------------------------------
// Host matching algebra
// ---------------------------------------------------------------------------

#[test]
fn decide_domain_boundaries() {
    let policy = policy(&["example.com"], &[], true);
    for target in [
        "https://example.com/",
        "https://app.example.com/",
        "https://deep.api.example.com/path",
        "app.example.com",
        "deep.api.example.com:8443",
    ] {
        assert!(allowed(&policy, target), "{target}");
    }
    for target in [
        "https://evil-example.com/",
        "https://example.com.evil.com/",
        "https://notexample.com/",
        "https://example.org/",
        "https://ample.com/",
    ] {
        assert!(!allowed(&policy, target), "{target}");
        assert!(decide(&policy, target).is_unmatched(), "{target}");
    }
}

#[test]
fn decide_wildcard_boundaries() {
    let policy = policy(&["*.example.com"], &[], true);
    assert!(allowed(&policy, "https://app.example.com/"));
    assert!(allowed(&policy, "https://deep.api.example.com/"));
    // Apex, lookalikes, and suffix hosts are out.
    for target in [
        "https://example.com/",
        "https://evil-example.com/",
        "https://app.example.com.evil.com/",
        "https://example.com.evil.com/",
    ] {
        assert!(!allowed(&policy, target), "{target}");
    }
    // A nested wildcard names only that subtree.
    let nested = policy(&["*.api.example.com"], &[], true);
    assert!(allowed(&nested, "https://v1.api.example.com/"));
    assert!(!allowed(&nested, "https://api.example.com/"));
    assert!(!allowed(&nested, "https://web.example.com/"));
}

#[test]
fn decide_exact_host_boundaries() {
    let policy = policy(&["=app.example.com"], &[], true);
    assert!(allowed(&policy, "https://app.example.com/"));
    assert!(allowed(&policy, "app.example.com"));
    for target in [
        "https://example.com/",
        "https://x.app.example.com/",
        "https://api.example.com/",
        "https://app.example.com.evil.com/",
        "https://evil-app.example.com/",
    ] {
        assert!(!allowed(&policy, target), "{target}");
    }
}

#[test]
fn decide_case_trailing_dot_port_scheme_and_credentials() {
    let policy = policy(&["example.com"], &[], true);
    // Host matching is case-insensitive and trailing-dot tolerant;
    // host-level rules are scheme- and port-agnostic.
    for target in [
        "https://APP.EXAMPLE.COM/",
        "https://app.example.com./",
        "https://app.example.com:8443/",
        "http://app.example.com/",
        "ws://app.example.com/socket",
        "wss://app.example.com/socket",
        "app.example.com:8080/path",
        "https://app.example.com/path?x=1#frag",
    ] {
        assert!(allowed(&policy, target), "{target}");
    }
    // Userinfo is not the host: the authority after '@' decides.
    assert!(!allowed(&policy, "https://app.example.com@evil.com/"));
    assert!(allowed(&policy, "https://evil.com@app.example.com/"));
    assert!(!allowed(&policy, "https://app.example.com%2e%2e@evil.com/"));
}

#[test]
fn decide_garbage_targets_fail_closed_or_pending() {
    let closed = policy(&["example.com"], &[], true);
    for target in ["", "   ", "not a host", "://", "https://", "http://"] {
        let decision = decide(&closed, target);
        assert!(
            !matches!(decision, ScopeDecision::Allowed { .. }),
            "{target:?}"
        );
        assert!(decision.is_unmatched(), "{target:?}: {decision:?}");
    }
    // Without fail-closed, unmatched is Pending, never Allowed.
    let open = policy(&["example.com"], &[], false);
    assert_eq!(decide(&open, "https://other.com/"), ScopeDecision::Pending);
    assert_eq!(decide(&open, ""), ScopeDecision::Pending);
    // No rules at all: exclusions-only semantics, nothing allowed by
    // a rule and nothing denied as unmatched.
    let empty = policy(&[], &[], true);
    assert_eq!(
        decide(&empty, "https://example.com/"),
        ScopeDecision::Pending
    );
}

#[test]
fn decide_exclusions_always_win() {
    // Exact-host exclusion inside a domain grant.
    let policy = policy(&["example.com"], &["=admin.example.com"], true);
    assert!(allowed(&policy, "https://app.example.com/"));
    let denied = decide(&policy, "https://admin.example.com/");
    assert!(
        matches!(&denied, ScopeDecision::Denied { reason } if reason.contains("out-of-scope")),
        "{denied:?}"
    );
    assert!(!denied.is_unmatched());
    // Domain exclusion covers its whole subtree.
    let policy = self::policy(&["example.com"], &["api.example.com"], true);
    assert!(!allowed(&policy, "https://api.example.com/"));
    assert!(!allowed(&policy, "https://v1.api.example.com/"));
    assert!(allowed(&policy, "https://web.example.com/"));
    // Wildcard exclusion beats an exact-host grant.
    let policy = self::policy(&["=app.example.com"], &["*.example.com"], true);
    assert!(!allowed(&policy, "https://app.example.com/"));
    // Denylist-only: excluded denied, everything else Pending.
    let policy = self::policy(&[], &["admin.example.com"], false);
    assert!(!allowed(&policy, "https://admin.example.com/"));
    assert!(!allowed(&policy, "https://x.admin.example.com/"));
    assert_eq!(
        decide(&policy, "https://app.example.com/"),
        ScopeDecision::Pending
    );
}

#[test]
fn decide_url_prefix_path_segment_boundaries() {
    let policy = policy(&["https://app.example.com/api"], &[], true);
    for target in [
        "https://app.example.com/api",
        "https://app.example.com/api/",
        "https://app.example.com/api/users",
        "https://app.example.com/api/users?id=1",
    ] {
        assert!(allowed(&policy, target), "{target}");
    }
    for target in [
        "https://app.example.com/api-admin",
        "https://app.example.com/ap",
        "https://app.example.com/other",
        "https://app.example.com/",
        "https://api.example.com/api",
        // A bare host is not a URL and cannot satisfy a URL prefix.
        "app.example.com",
    ] {
        assert!(!allowed(&policy, target), "{target}");
    }
    // Trailing-slash prefix: the bare segment itself is outside.
    let slashed = self::policy(&["https://app.example.com/api/"], &[], true);
    assert!(allowed(&slashed, "https://app.example.com/api/users"));
    assert!(!allowed(&slashed, "https://app.example.com/api"));
    // Root prefix covers every path on that origin only.
    let root = self::policy(&["https://app.example.com/"], &[], true);
    assert!(allowed(&root, "https://app.example.com/anything/deep"));
    assert!(!allowed(&root, "https://api.example.com/anything"));
}

#[test]
fn decide_url_prefix_origin_scheme_port_and_query() {
    let policy = policy(&["https://app.example.com/api"], &[], true);
    // Origin is exact: scheme and non-default port are part of it.
    assert!(!allowed(&policy, "http://app.example.com/api"));
    assert!(!allowed(&policy, "https://app.example.com:8443/api"));
    // The default port spelled out is the same origin.
    assert!(allowed(&policy, "https://app.example.com:443/api"));
    assert!(!allowed(&policy, "https://app.example.com@evil.com/api"));
    // An explicit query in the prefix must match exactly.
    let queried = self::policy(&["https://app.example.com/api?key=1"], &[], true);
    assert!(allowed(&queried, "https://app.example.com/api?key=1"));
    assert!(!allowed(&queried, "https://app.example.com/api?key=2"));
    assert!(!allowed(&queried, "https://app.example.com/api"));
}

#[test]
fn decide_ip_and_cidr_boundaries() {
    let exact = policy(&["203.0.113.7"], &[], true);
    assert!(allowed(&exact, "https://203.0.113.7/"));
    assert!(allowed(&exact, "https://203.0.113.7:8443/"));
    assert!(allowed(&exact, "203.0.113.7"));
    assert!(!allowed(&exact, "https://203.0.113.8/"));
    // A hostname never satisfies an IP rule, and vice versa.
    assert!(!allowed(&exact, "https://app.example.com/"));
    let domain = self::policy(&["example.com"], &[], true);
    assert!(!allowed(&domain, "https://203.0.113.7/"));

    let cidr = self::policy(&["203.0.113.0/24"], &[], true);
    assert!(allowed(&cidr, "https://203.0.113.0/"));
    assert!(allowed(&cidr, "https://203.0.113.255/"));
    assert!(!allowed(&cidr, "https://203.0.114.1/"));
    assert!(!allowed(&cidr, "https://app.example.com/"));

    let host_route = self::policy(&["203.0.113.7/32"], &[], true);
    assert!(allowed(&host_route, "203.0.113.7"));
    assert!(!allowed(&host_route, "203.0.113.8"));

    let all_v4 = self::policy(&["0.0.0.0/0"], &[], true);
    assert!(allowed(&all_v4, "https://198.51.100.9/"));
    assert!(!allowed(&all_v4, "https://[2001:db8::1]/"));
}

#[test]
fn decide_ipv6_exact_and_bracketed() {
    let policy = policy(&["2001:db8::1"], &[], true);
    assert!(allowed(&policy, "https://[2001:db8::1]/"));
    assert!(allowed(&policy, "https://[2001:db8::1]:8443/"));
    assert!(!allowed(&policy, "https://[2001:db8::2]/"));
    let loopback = self::policy(&["::1"], &[], true);
    assert!(allowed(&loopback, "http://[::1]:3000/"));
    assert!(!allowed(&loopback, "http://127.0.0.1:3000/"));
}

#[test]
fn pattern_describe_roundtrip_and_lossy_forms() {
    // Exact-host and wildcard descriptions re-parse to themselves;
    // this is what grant extension relies on.
    for entry in ["=app.example.com", "*.example.com"] {
        let pattern = ScopePattern::parse(entry).unwrap();
        assert_eq!(ScopePattern::parse(&pattern.describe()), Some(pattern));
    }
    // Characterization: domain/IP/CIDR/URL-prefix descriptions are
    // display forms, not rules. Re-parsing them yields nothing or a
    // pattern the validator refuses, so any code rebuilding rules
    // from descriptions must not use them as scope entries.
    for entry in [
        "example.com",
        "203.0.113.7",
        "203.0.113.0/24",
        "https://app.example.com/api",
    ] {
        let described = ScopePattern::parse(entry).unwrap().describe();
        assert!(
            validate_scope_entry(&described).is_err(),
            "{entry} described as {described} must not validate as a rule"
        );
    }
}

#[test]
fn grant_warnings_and_mismatch_hints() {
    assert_eq!(grant_warnings(&["example.com".to_string()]).len(), 0);
    assert_eq!(grant_warnings(&["203.0.113.0/24".to_string()]).len(), 0);
    assert_eq!(grant_warnings(&["not a rule!!".to_string()]).len(), 0);
    let warnings = grant_warnings(&[
        "https://app.example.com".to_string(),
        "*.example.com".to_string(),
        "=api.example.com".to_string(),
    ]);
    assert_eq!(warnings.len(), 3, "{warnings:?}");
    assert!(warnings[0].contains("URL-prefix"), "{}", warnings[0]);
    assert!(warnings[1].contains("apex"), "{}", warnings[1]);
    assert!(warnings[2].contains("exact-host"), "{}", warnings[2]);

    let wildcard = policy(&["*.example.com"], &[], true);
    let hint = mismatch_hint(&wildcard, "https://example.com/").expect("apex hint");
    assert!(hint.contains("apex"), "{hint}");
    assert!(mismatch_hint(&wildcard, "https://app.example.com/").is_none());
    let exact = self::policy(&["=app.example.com"], &[], true);
    let hint = mismatch_hint(&exact, "https://x.app.example.com/").expect("sub hint");
    assert!(hint.contains("exact-host"), "{hint}");
    assert!(mismatch_hint(&exact, "https://other.com/").is_none());
    let domain = self::policy(&["example.com"], &[], true);
    assert!(mismatch_hint(&domain, "https://app.example.com/").is_none());
    assert!(mismatch_hint(&domain, "not a host").is_none());
}

#[test]
fn normalize_host_extraction_boundaries() {
    assert_eq!(
        normalize_host("https://user:secret@APP.example.com:8443/x").as_deref(),
        Some("app.example.com")
    );
    assert_eq!(
        normalize_host("app.example.com.").as_deref(),
        Some("app.example.com")
    );
    assert_eq!(
        normalize_host("203.0.113.7:8080").as_deref(),
        Some("203.0.113.7")
    );
    assert_eq!(normalize_host(""), None);
    assert_eq!(normalize_host("not a host"), None);
    assert_eq!(normalize_host("https://"), None);
}

// ---------------------------------------------------------------------------
// Gate wiring: tool classes, extraction, redirects, sessions
// ---------------------------------------------------------------------------

#[test]
fn network_tool_classification_boundaries() {
    for tool in [
        "webfetch", "httpx", "nuclei", "probe", "har", "ws", "graphql", "http",
    ] {
        assert!(is_network_tool(tool), "{tool}");
    }
    assert!(is_mcp_tool("mcp__server__fetch"));
    assert!(is_network_tool("mcp__server__fetch"));
    // Search contacts the provider, not the target; local tools and
    // destination-field tools are not scanner-class network tools.
    // code_nav is a local language server; oob is an inbound
    // listener (start_dns included) — neither egresses to a target.
    for tool in [
        "websearch",
        "read",
        "write",
        "browser",
        "open",
        "bash",
        "code_nav",
        "oob",
    ] {
        assert!(!is_network_tool(tool), "{tool}");
    }
    assert!(is_shell_tool("bash"));
    assert!(!is_shell_tool("webfetch"));
}

#[test]
fn enforce_network_tools_and_ungated_tools() {
    let session = unique_session("enforce");
    set_session_scope(&session, Some(policy(&["example.com"], &[], true)));
    let ctx = ctx_for(&session);
    for tool in ["webfetch", "har", "ws", "graphql"] {
        assert!(
            enforce_call(&ctx, tool, &json!({"url": "https://app.example.com/"})).is_ok(),
            "{tool} in-scope"
        );
        let err =
            enforce_call(&ctx, tool, &json!({"url": "https://evil-example.com/"})).unwrap_err();
        assert!(err.contains("fail-closed"), "{tool}: {err}");
    }
    // Non-network tools are not gated even when they mention a URL,
    // and search is not a target contact.
    assert!(enforce_call(&ctx, "read", &json!({"url": "https://evil.com/"})).is_ok());
    assert!(enforce_call(&ctx, "websearch", &json!({"query": "evil.com"})).is_ok());
    assert!(enforce_call(&ctx, "code_nav", &json!({"file": "src/lib.rs"})).is_ok());
    assert!(
        enforce_call(
            &ctx,
            "oob",
            &json!({"action": "start_dns", "base_domain": "evil.com"})
        )
        .is_ok()
    );
    // Local har corpus actions send nothing: not gated even when
    // they name an out-of-scope URL as recorded evidence.
    for input in [
        json!({"action": "list"}),
        json!({"action": "search", "query": "evil.com"}),
        json!({"action": "record", "url": "https://evil.com/", "status": 200}),
    ] {
        assert!(enforce_call(&ctx, "har", &input).is_ok(), "{input}");
    }
    // har replay egresses: an explicit in-scope url passes, an
    // out-of-scope one fails closed, and no url at all is an
    // opaque destination (the stored entry's URL) and refuses.
    assert!(
        enforce_call(
            &ctx,
            "har",
            &json!({"action": "replay", "index": 0, "url": "https://app.example.com/"})
        )
        .is_ok()
    );
    assert!(
        enforce_call(&ctx, "har", &json!({"action": "replay", "index": 0})).is_err(),
        "replay without url must not wave stored-entry egress through"
    );
    clear_session_scope(&session);
    // No scope installed: ordinary sessions are unaffected.
    assert!(enforce_call(&ctx, "webfetch", &json!({"url": "https://evil.com/"})).is_ok());
}

#[test]
fn enforce_mcp_opaque_and_named_destinations() {
    let session = unique_session("mcp");
    set_session_scope(&session, Some(policy(&["example.com"], &[], true)));
    let ctx = ctx_for(&session);
    // Opaque MCP egress in a scoped session refuses.
    assert!(enforce_call(&ctx, "mcp__srv__fetch", &json!({})).is_err());
    assert!(
        enforce_call(
            &ctx,
            "mcp__srv__fetch",
            &json!({"endpoint": "https://app.example.com/"})
        )
        .is_ok()
    );
    assert!(
        enforce_call(
            &ctx,
            "mcp__srv__fetch",
            &json!({"endpoint": "https://evil.com/"})
        )
        .is_err()
    );
    clear_session_scope(&session);
}

#[test]
fn enforce_shell_destinations_and_dynamic_targets() {
    let session = unique_session("shell");
    set_session_scope(&session, Some(policy(&["example.com"], &[], true)));
    let ctx = ctx_for(&session);
    assert!(
        enforce_call(
            &ctx,
            "bash",
            &json!({"command": "curl https://app.example.com/"})
        )
        .is_ok()
    );
    assert!(
        enforce_call(
            &ctx,
            "bash",
            &json!({"command": "curl https://evil-example.com/"})
        )
        .is_err()
    );
    // A destination only known at run time fails closed.
    assert!(enforce_call(&ctx, "bash", &json!({"command": "curl \"$TARGET\""})).is_err());
    // Local shell work with no network program is not gated.
    assert!(enforce_call(&ctx, "bash", &json!({"command": "echo hello"})).is_ok());
    // Extraction itself: sorted, deduplicated, segment-scoped.
    assert_eq!(
        shell_network_targets(
            "curl https://app.example.com/ && curl https://app.example.com/",
            None
        ),
        vec!["https://app.example.com/"]
    );
    assert!(shell_network_targets("echo https://evil.com/", None).is_empty());
    clear_session_scope(&session);
}

#[test]
fn enforce_multi_target_proxy_and_connect_to_laundering() {
    let session = unique_session("laundering");
    set_session_scope(&session, Some(policy(&["example.com"], &[], true)));
    let ctx = ctx_for(&session);
    // Every target is checked, not just the first.
    assert!(
        enforce_call(
            &ctx,
            "httpx",
            &json!({"targets": ["https://app.example.com/", "https://evil.com/"]})
        )
        .is_err()
    );
    // An in-scope URL cannot launder egress through an unnamed proxy.
    assert!(
        enforce_call(
            &ctx,
            "webfetch",
            &json!({"url": "https://app.example.com/", "proxy": "http://evil.com:8080"})
        )
        .is_err()
    );
    assert!(
        enforce_call(
            &ctx,
            "webfetch",
            &json!({"url": "https://app.example.com/", "proxy": "http://proxy.example.com:8080"})
        )
        .is_ok()
    );
    // Raw-wire tool: connect_to is the real destination; the host
    // header override is not.
    assert!(
        enforce_call(
            &ctx,
            "http",
            &json!({"url": "https://app.example.com/", "connect_to": "evil.com:443"})
        )
        .is_err()
    );
    assert!(
        enforce_call(
            &ctx,
            "http",
            &json!({"url": "https://app.example.com/", "host": "evil.com"})
        )
        .is_ok()
    );
    clear_session_scope(&session);
}

#[test]
fn all_targets_extraction_shapes() {
    // Nested target objects and arrays are walked; results are
    // sorted and deduplicated.
    let targets = all_targets_from_input(
        "httpx",
        &json!({"targets": ["https://b.example.com/", {"url": "https://a.example.com/"}],
                "url": "https://b.example.com/"}),
    );
    assert_eq!(
        targets,
        vec!["https://a.example.com/", "https://b.example.com/"]
    );
    // Short key aliases only count when the value looks like a target.
    assert!(all_targets_from_input("katana", &json!({"d": "3"})).is_empty());
    assert_eq!(
        all_targets_from_input("katana", &json!({"u": "app.example.com"})),
        vec!["app.example.com"]
    );
    // Non-target keys and non-object input contribute nothing.
    assert!(
        all_targets_from_input("webfetch", &json!({"headers": "https://evil.com/"})).is_empty()
    );
    assert!(all_targets_from_input("webfetch", &json!("https://evil.com/")).is_empty());
    // The raw-wire tool only gates its URL, connect_to, and proxies.
    assert_eq!(
        all_targets_from_input(
            "http",
            &json!({"url": "https://app.example.com/", "host": "evil.com",
                    "connect_to": "api.example.com:443"})
        ),
        vec!["api.example.com:443", "https://app.example.com/"]
    );
}

#[test]
fn check_redirect_hops_re_evaluated() {
    let session = unique_session("redirect");
    // No scope: redirects are not gated here.
    assert!(check_redirect(&session, "webfetch", "https://a.com/", "https://evil.com/").is_ok());
    set_session_scope(
        &session,
        Some(policy(&["example.com"], &["=admin.example.com"], true)),
    );
    assert!(
        check_redirect(
            &session,
            "webfetch",
            "https://app.example.com/",
            "https://api.example.com/"
        )
        .is_ok()
    );
    // An allowed origin cannot redirect out of the engagement, into
    // an excluded host, or to a lookalike.
    for to in [
        "https://evil.com/",
        "https://admin.example.com/",
        "https://evil-example.com/",
        "https://app.example.com@evil.com/",
    ] {
        assert!(
            check_redirect(&session, "webfetch", "https://app.example.com/", to).is_err(),
            "{to}"
        );
    }
    clear_session_scope(&session);
}

#[test]
fn malformed_installed_policy_refuses_network_work() {
    let session = unique_session("malformed");
    // A stored uppercase exact-host rule can never match normalized
    // hosts; honouring the rest would silently narrow the grant.
    let malformed = ScopePolicy {
        in_scope: vec![ScopePattern::Host("APP.EXAMPLE.COM".to_string())],
        out_of_scope: Vec::new(),
        fail_closed: true,
        excluded_vuln_classes: Vec::new(),
        max_rate_rps: 5,
        max_concurrent: 4,
        host_pacing: Default::default(),
    };
    set_session_scope(&session, Some(malformed));
    assert!(session_malformed_scope(&session).is_some());
    assert!(
        enforce_call(
            &ctx_for(&session),
            "webfetch",
            &json!({"url": "https://app.example.com/"})
        )
        .is_err()
    );
    assert!(
        check_redirect(
            &session,
            "webfetch",
            "https://a.com/",
            "https://app.example.com/"
        )
        .is_err()
    );
    // A malformed policy authorizes nothing, not even user direction.
    assert!(!is_user_directed(&session, "https://app.example.com/"));
    // Replacing it with a well-formed policy clears the refusal.
    set_session_scope(&session, Some(policy(&["example.com"], &[], true)));
    assert!(session_malformed_scope(&session).is_none());
    assert!(
        enforce_call(
            &ctx_for(&session),
            "webfetch",
            &json!({"url": "https://app.example.com/"})
        )
        .is_ok()
    );
    clear_session_scope(&session);
}

#[test]
fn malformed_pattern_variants_detected_at_install() {
    for pattern in [
        ScopePattern::UrlPrefix("https://".to_string()),
        ScopePattern::UrlPrefix("ftp://app.example.com/".to_string()),
        ScopePattern::Ipv4Cidr {
            network: 0,
            prefix: 33,
        },
        ScopePattern::Domain("exa mple.com".to_string()),
        ScopePattern::Domain("EXAMPLE.COM".to_string()),
        ScopePattern::SubdomainsOf("*.example.com".to_string()),
        ScopePattern::Host("app.example.com.".to_string()),
    ] {
        let session = unique_session("malformed-variant");
        let policy = ScopePolicy {
            in_scope: vec![pattern.clone()],
            out_of_scope: Vec::new(),
            fail_closed: true,
            excluded_vuln_classes: Vec::new(),
            max_rate_rps: 5,
            max_concurrent: 4,
            host_pacing: Default::default(),
        };
        set_session_scope(&session, Some(policy));
        assert!(
            session_malformed_scope(&session).is_some(),
            "{pattern:?} must be flagged malformed"
        );
        clear_session_scope(&session);
    }
}

#[test]
fn session_isolation_grant_record_and_restore() {
    let a = unique_session("isolation-a");
    let b = unique_session("isolation-b");
    let policy_a = policy(&["example.com"], &[], true);
    set_session_scope_with_grant(
        &a,
        policy_a.clone(),
        ScopeGrant::new("operator_cli", &policy_a),
    );
    set_session_scope(&b, Some(policy(&["other.com"], &[], true)));
    assert!(allowed(
        &session_scope_policy(&a).unwrap(),
        "https://app.example.com/"
    ));
    assert!(!allowed(
        &session_scope_policy(&b).unwrap(),
        "https://app.example.com/"
    ));
    assert_eq!(
        session_scope_grant(&a).map(|grant| grant.source),
        Some("operator_cli".to_string())
    );
    assert!(session_scope_grant(&b).is_none());
    // Clearing one session leaves the other untouched.
    clear_session_scope(&a);
    assert!(session_scope_policy(&a).is_none());
    assert!(session_scope_policy(&b).is_some());
    // Restore with no pair removes the entry; restore with a pair
    // reinstalls policy and grant together (rollback discipline).
    restore_session_scope(&b, None, None);
    assert!(session_scope_policy(&b).is_none());
    restore_session_scope(
        &b,
        Some(policy_a.clone()),
        Some(ScopeGrant::new("restored_engagement", &policy_a)),
    );
    assert!(session_scope_policy(&b).is_some());
    assert_eq!(
        session_scope_grant(&b).map(|grant| grant.source),
        Some("restored_engagement".to_string())
    );
    // A bare install clears any stale grant record.
    set_session_scope(&b, Some(policy_a));
    assert!(session_scope_grant(&b).is_none());
    clear_session_scope(&b);
}

#[test]
fn is_user_directed_matrix() {
    let session = unique_session("user-directed");
    assert!(!is_user_directed(&session, "https://app.example.com/"));
    set_session_scope(
        &session,
        Some(policy(&["example.com"], &["=admin.example.com"], true)),
    );
    assert!(is_user_directed(&session, "https://app.example.com/"));
    assert!(!is_user_directed(&session, "http://localhost:3000/"));
    assert!(!is_user_directed(&session, "https://admin.example.com/"));
    assert!(!is_user_directed(&session, "https://evil-example.com/"));
    assert!(!is_user_directed(&session, "not a host"));
    clear_session_scope(&session);
    // A user-declared local lab is user-directed exactly as named.
    set_session_scope(&session, Some(policy(&["=localhost"], &[], true)));
    assert!(is_user_directed(&session, "http://localhost:3000/"));
    assert!(!is_user_directed(&session, "http://127.0.0.1:3000/"));
    clear_session_scope(&session);
}

#[test]
fn scope_grant_record_carries_source_and_summary() {
    let policy = policy(&["*.example.com"], &["admin.example.com"], true);
    let grant = ScopeGrant::new("operator_cli", &policy);
    assert_eq!(grant.source, "operator_cli");
    assert!(grant.summary.contains("*.example.com"), "{}", grant.summary);
    assert!(grant.summary.contains("fail-closed"), "{}", grant.summary);
    assert!(grant.granted_at.contains('T'), "{}", grant.granted_at);
}

#[test]
fn enforce_denylist_only_and_non_enforcing_policies() {
    let session = unique_session("denylist");
    set_session_scope(&session, Some(policy(&[], &["admin.example.com"], true)));
    let ctx = ctx_for(&session);
    assert!(
        enforce_call(
            &ctx,
            "webfetch",
            &json!({"url": "https://admin.example.com/"})
        )
        .is_err()
    );
    assert!(
        enforce_call(
            &ctx,
            "webfetch",
            &json!({"url": "https://anything.example.org/"})
        )
        .is_ok()
    );
    // Non-enforcing allowlist: unmatched passes, excluded refuses.
    set_session_scope(
        &session,
        Some(policy(&["example.com"], &["=admin.example.com"], false)),
    );
    assert!(enforce_call(&ctx, "webfetch", &json!({"url": "https://other.com/"})).is_ok());
    assert!(
        enforce_call(
            &ctx,
            "webfetch",
            &json!({"url": "https://admin.example.com/"})
        )
        .is_err()
    );
    clear_session_scope(&session);
}
