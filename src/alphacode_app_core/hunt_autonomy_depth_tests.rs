//! Depth tests for hunt autonomy: instruction parsing, published
//! program scope, containment intersection, grant provenance/expiry,
//! program scoring, and the rotation queue.
//!
//! These complement the unit tests inside `hunt_autonomy.rs`; they pin
//! boundary behaviour (quoted/hypothetical installs, wildcard and
//! exact-host edges, corrupt published documents, never-widen
//! intersection, 12h expiry) through the public API only. A few tests
//! are explicit characterizations of current limitations, marked as
//! such, so a future fix changes them deliberately rather than
//! silently.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::alphacode_security_core::engagement_grant::pattern_contains;
use crate::alphacode_security_core::scope_gate::{ScopeDecision, ScopePattern, decide};
use crate::hunt_autonomy::{
    DEFAULT_CONCURRENCY, DEFAULT_RATE_RPS, INSTRUCTION_GRANT_TTL_SECS, InstallOutcome,
    ProgramQueueEntry, ProgramRef, ProgramStatus, PublishedScope, commit_program_shortlist,
    grant_expiry_unix, grant_is_expired, install_scope_from_operator_instruction, instruction_hash,
    intersect_rules, load_program_queue, parse_operator_instruction, parse_program_directory,
    parse_published_scope, program_scope_url, programs_remaining, rotate_program,
    save_program_queue, score_program,
};
use crate::tool::scope::{
    ScopeGrant, clear_session_scope, policy_from_lists_checked, session_scope_grant,
    session_scope_policy, set_session_scope_with_grant,
};

static SESSION_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn unique_session(slug: &str) -> String {
    let n = SESSION_COUNTER.fetch_add(1, Ordering::SeqCst);
    format!("hunt-depth-{slug}-{}-{n}", std::process::id())
}

fn unique_temp_dir(slug: &str) -> PathBuf {
    let n = SESSION_COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "alphacode-hunt-depth-{slug}-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn rules(text: &str) -> Vec<String> {
    parse_operator_instruction(text).in_scope
}

fn allowed(policy_rules: &[String], exclusions: &[String], target: &str) -> bool {
    let policy = policy_from_lists_checked(policy_rules, exclusions, true, &[], 5, 4)
        .expect("test policy must validate");
    matches!(decide(&policy, target), ScopeDecision::Allowed { .. })
}

fn published(in_scope: &[&str], out_of_scope: &[&str]) -> PublishedScope {
    PublishedScope {
        program: None,
        in_scope: in_scope.iter().map(|s| s.to_string()).collect(),
        out_of_scope: out_of_scope.iter().map(|s| s.to_string()).collect(),
        excluded_vuln_classes: Vec::new(),
        rate_rps: None,
        concurrency: None,
        snapshot_hash: String::new(),
    }
}

fn queue_entry(handle: &str, score: f64) -> ProgramQueueEntry {
    ProgramQueueEntry {
        program: ProgramRef {
            platform: "hackerone".to_string(),
            handle: handle.to_string(),
        },
        scope_ref: None,
        score,
        status: ProgramStatus::Queued,
        parked_cells: 0,
    }
}

// ---------------------------------------------------------------------------
// Instruction parser: exact-host installation
// ---------------------------------------------------------------------------

#[test]
fn parser_url_variants_install_exact_host_only() {
    // Port, path, query, fragment, credentials, and case never widen
    // or change the named host; scope is host-level.
    for text in [
        "hunt https://app.example.com/login",
        "hunt https://app.example.com:8443/login?next=/admin#frag",
        "hunt http://app.example.com",
        "hunt https://user:secret@app.example.com/",
        "hunt HTTPS://APP.EXAMPLE.COM/Login",
        "hunt https://app.example.com./login",
    ] {
        let parsed = rules(text);
        assert_eq!(parsed.len(), 1, "{text}: {parsed:?}");
        assert!(parsed[0].contains("app.example.com"), "{text}: {parsed:?}");
        assert!(!parsed[0].contains("secret"), "{text}: {parsed:?}");
        assert!(!parsed[0].contains("8443"), "{text}: {parsed:?}");
    }
    assert_eq!(
        rules("hunt https://app.example.com:8443/login"),
        vec!["=app.example.com"]
    );
}

#[test]
fn parser_bare_host_punctuation_and_trailing_dot() {
    assert_eq!(rules("hunt app.example.com."), vec!["=app.example.com"]);
    assert_eq!(
        rules("hunt (app.example.com), [api.example.com];"),
        vec!["=app.example.com", "=api.example.com"]
    );
    assert_eq!(
        rules("hunt app.example.com, api.example.com"),
        vec!["=app.example.com", "=api.example.com"]
    );
    assert_eq!(rules("hunt <app.example.com>"), vec!["=app.example.com"]);
    assert_eq!(rules("hunt APP.EXAMPLE.COM"), vec!["=app.example.com"]);
}

#[test]
fn parser_bare_host_never_covers_parent_or_subdomains() {
    let parsed = rules("bug bounty hunt app.example.com");
    assert_eq!(parsed, vec!["=app.example.com"]);
    assert!(allowed(&parsed, &[], "https://app.example.com/"));
    assert!(!allowed(&parsed, &[], "https://example.com/"));
    assert!(!allowed(&parsed, &[], "https://x.app.example.com/"));
    assert!(!allowed(&parsed, &[], "https://api.example.com/"));
    assert!(!allowed(&parsed, &[], "https://app.example.com.evil.com/"));
    assert!(!allowed(&parsed, &[], "https://evil-app.example.com/"));
}

#[test]
fn parser_subdomain_covering_phrasings_install_bare_domain() {
    for text in [
        "hunt subdomains of example.com",
        "hunt all subdomains of example.com",
        "hunt including subdomains example.com",
        "hunt all subdomains of https://example.com/",
    ] {
        assert_eq!(rules(text), vec!["example.com"], "{text}");
    }
    let parsed = rules("hunt all subdomains of example.com");
    assert!(allowed(&parsed, &[], "https://example.com/"));
    assert!(allowed(&parsed, &[], "https://deep.api.example.com/"));
    assert!(!allowed(&parsed, &[], "https://evil-example.com/"));
}

#[test]
fn parser_wildcard_only_as_written_and_validated() {
    assert_eq!(rules("hunt *.example.com"), vec!["*.example.com"]);
    assert_eq!(rules("hunt *.api.example.com"), vec!["*.api.example.com"]);
    assert_eq!(rules("hunt *.EXAMPLE.COM"), vec!["*.example.com"]);
    for text in [
        "hunt *.com",
        "hunt *.*.example.com",
        "hunt *.example.com:8080",
        "hunt *.example.com/path",
        "hunt *example.com",
        "hunt *.example.c",
        "hunt *.-bad.example.com",
        "hunt *",
    ] {
        assert!(rules(text).is_empty(), "{text}: {:?}", rules(text));
    }
    // Wildcard covers strict subdomains (deep included), never apex.
    let parsed = rules("hunt *.example.com");
    assert!(allowed(&parsed, &[], "https://api.example.com/"));
    assert!(allowed(&parsed, &[], "https://deep.api.example.com/"));
    assert!(!allowed(&parsed, &[], "https://example.com/"));
    assert!(!allowed(&parsed, &[], "https://evil-example.com/"));
}

#[test]
fn parser_exact_host_spellings_as_written() {
    assert_eq!(rules("hunt =app.example.com"), vec!["=app.example.com"]);
    assert_eq!(rules("hunt host:app.example.com"), vec!["=app.example.com"]);
    assert_eq!(rules("hunt =203.0.113.7"), vec!["=203.0.113.7"]);
    assert_eq!(rules("hunt host:203.0.113.7"), vec!["=203.0.113.7"]);
    assert!(rules("hunt =notahost").is_empty());
    assert!(rules("hunt =app.example.com:8080").is_empty());
}

#[test]
fn parser_quoted_targets_install_nothing() {
    for text in [
        "hunt \"app.example.com\"",
        "hunt 'app.example.com'",
        "hunt `app.example.com`",
        "the report said \"hunt app.example.com\" yesterday",
    ] {
        assert!(rules(text).is_empty(), "{text}: {:?}", rules(text));
    }
    // A quoted mention does not poison a later genuine instruction.
    assert_eq!(
        rules("\"app.example.com\" is the old target. Hunt api.example.com"),
        vec!["=api.example.com"]
    );
}

#[test]
fn parser_apostrophe_blanks_rest_of_sentence_characterization() {
    // Characterization: quote stripping treats the apostrophe in
    // "don't" as an opening quote, so the remainder installs nothing.
    // That is fail-narrow (the excluded host is not installed either),
    // but the exclusion is lost with it.
    let parsed = parse_operator_instruction("hunt app.example.com, don't test admin.example.com");
    assert_eq!(parsed.in_scope, vec!["=app.example.com"]);
    assert!(parsed.exclusions.is_empty(), "{parsed:?}");
}

#[test]
fn parser_hypothetical_and_question_sentences_install_nothing() {
    for text in [
        "hypothetically hunt app.example.com",
        "for example, hunt app.example.com",
        "suppose we hunt app.example.com",
        "what if we hunt app.example.com",
        "imagine hunting app.example.com",
        "example target: app.example.com",
        "sample target app.example.com",
        "should we hunt app.example.com?",
        "hunt app.example.com?",
    ] {
        assert!(rules(text).is_empty(), "{text}: {:?}", rules(text));
    }
    // Sentence-scoped: a hypothetical first sentence does not block a
    // genuine second sentence, and vice versa.
    assert_eq!(
        rules("for example app.example.com. Hunt api.example.com"),
        vec!["=api.example.com"]
    );
    assert_eq!(
        rules("should we hunt app.example.com? Hunt api.example.com"),
        vec!["=api.example.com"]
    );
    assert_eq!(
        rules("hunt api.example.com. For example app.example.com"),
        vec!["=api.example.com"]
    );
}

#[test]
fn parser_question_mark_mid_sentence_drops_only_that_token() {
    // The sentence does not end in '?', so it is scanned; the token
    // carrying '?' is not a valid hostname and installs nothing.
    assert_eq!(
        rules("hunt app.example.com? then api.example.com"),
        vec!["=api.example.com"]
    );
}

#[test]
fn parser_platform_program_urls_name_program_not_host() {
    for (text, platform, handle) in [
        ("hunt https://hackerone.com/acme", "hackerone", "acme"),
        (
            "hunt https://www.hackerone.com/Acme/policy",
            "hackerone",
            "acme",
        ),
        (
            "hunt https://bugcrowd.com/acme-corp",
            "bugcrowd",
            "acme-corp",
        ),
        ("hunt https://www.bugcrowd.com/acme?x=1", "bugcrowd", "acme"),
        ("hunt https://yeswehack.com/acme", "yeswehack", "acme"),
        ("hunt https://www.yeswehack.com/acme", "yeswehack", "acme"),
        ("hunt https://intigriti.com/acme", "intigriti", "acme"),
        ("hunt https://www.intigriti.com/acme", "intigriti", "acme"),
    ] {
        let parsed = parse_operator_instruction(text);
        assert!(parsed.in_scope.is_empty(), "{text}: {parsed:?}");
        assert_eq!(
            parsed.program,
            Some(ProgramRef {
                platform: platform.to_string(),
                handle: handle.to_string(),
            }),
            "{text}"
        );
        assert!(parsed.has_target(), "{text}");
    }
}

#[test]
fn parser_platform_reserved_paths_and_root_name_no_program() {
    for text in [
        "hunt https://hackerone.com/",
        "hunt https://hackerone.com/opportunities",
        "hunt https://hackerone.com/programs",
        "hunt https://hackerone.com/directory",
        // Characterization: the first path segment is the handle
        // candidate, so /programs/<handle> names no program.
        "hunt https://hackerone.com/programs/acme",
        "hunt https://yeswehack.com/programs/acme",
    ] {
        let parsed = parse_operator_instruction(text);
        assert!(parsed.program.is_none(), "{text}: {parsed:?}");
        assert!(parsed.in_scope.is_empty(), "{text}: {parsed:?}");
        assert!(!parsed.has_target(), "{text}");
    }
}

#[test]
fn parser_platform_bare_host_and_lookalikes() {
    // The platform host alone names neither a program nor a target.
    assert!(rules("hunt hackerone.com").is_empty());
    assert!(rules("hunt www.bugcrowd.com").is_empty());
    // A subdomain of a platform, or a lookalike suffix host, is an
    // ordinary exact host: platform matching is exact.
    assert_eq!(rules("hunt api.hackerone.com"), vec!["=api.hackerone.com"]);
    assert_eq!(
        rules("hunt hackerone.com.evil.com"),
        vec!["=hackerone.com.evil.com"]
    );
    assert_eq!(rules("hunt evilhackerone.com"), vec!["=evilhackerone.com"]);
}

#[test]
fn parser_program_by_name_forms() {
    for (text, platform, handle) in [
        ("hunt the hackerone program acme", "hackerone", "acme"),
        ("bugcrowd program acme-corp please", "bugcrowd", "acme-corp"),
        ("yeswehack program acme_corp", "yeswehack", "acme_corp"),
        ("intigriti program ACME", "intigriti", "acme"),
    ] {
        let parsed = parse_operator_instruction(text);
        assert_eq!(
            parsed
                .program
                .as_ref()
                .map(|p| (p.platform.as_str(), p.handle.as_str())),
            Some((platform, handle)),
            "{text}"
        );
    }
    // A stopword where the handle should be names no program, and the
    // parser does not skip ahead to a later token.
    for text in [
        "hunt the hackerone program",
        "hunt the hackerone program for acme",
        "hackerone program the acme",
    ] {
        assert!(parse_operator_instruction(text).program.is_none(), "{text}");
    }
}

#[test]
fn parser_program_name_with_host_also_installs_host() {
    // Characterization: "hackerone program <host>" records the host
    // string as the handle and the token scan still installs the
    // exact host. Intersection with published scope is what contains
    // it at install time.
    let parsed = parse_operator_instruction("hunt the hackerone program app.example.com");
    assert_eq!(parsed.in_scope, vec!["=app.example.com"]);
    assert_eq!(
        parsed.program.as_ref().map(|p| p.handle.as_str()),
        Some("app.example.com")
    );
}

#[test]
fn parser_ip_literals_and_cidr_as_written() {
    assert_eq!(rules("hunt 203.0.113.7"), vec!["=203.0.113.7"]);
    assert_eq!(rules("hunt 203.0.113.0/24"), vec!["203.0.113.0/24"]);
    assert_eq!(rules("hunt 203.0.113.7/32"), vec!["203.0.113.7/32"]);
    assert_eq!(rules("hunt 0.0.0.0/0"), vec!["0.0.0.0/0"]);
    assert_eq!(rules("hunt 2001:db8::1"), vec!["=2001:db8::1"]);
    assert_eq!(rules("hunt [2001:db8::1]"), vec!["=2001:db8::1"]);
    assert_eq!(
        rules("hunt https://203.0.113.7:8443/admin"),
        vec!["=203.0.113.7"]
    );
    for text in [
        "hunt 203.0.113.0/33",
        "hunt 203.0.113.0/-1",
        "hunt 999.1.1.1",
        "hunt 203.0.113.0/24/path",
        // Characterization: leading colons are trimmed as punctuation,
        // so a bare ::1 collapses to a non-host token.
        "hunt ::1",
    ] {
        assert!(rules(text).is_empty(), "{text}: {:?}", rules(text));
    }
    let v6_url = rules("hunt https://[2001:db8::1]/admin");
    assert_eq!(v6_url.len(), 1, "{v6_url:?}");
    assert!(v6_url[0].contains("2001:db8::1"), "{v6_url:?}");
}

#[test]
fn parser_localhost_forms() {
    // Bare/exact localhost has no dot and installs nothing; the URL
    // form names it exactly, which is how a local lab is authorized.
    assert!(rules("hunt localhost").is_empty());
    assert!(rules("hunt =localhost").is_empty());
    assert_eq!(
        rules("hunt http://localhost:3000/admin"),
        vec!["=localhost"]
    );
    assert_eq!(rules("hunt http://127.0.0.1:8080/"), vec!["=127.0.0.1"]);
    assert_eq!(
        rules("hunt https://localhost.example.com"),
        vec!["=localhost.example.com"]
    );
}

#[test]
fn parser_idn_and_punycode() {
    assert_eq!(rules("hunt xn--mnchen-3ya.de"), vec!["=xn--mnchen-3ya.de"]);
    // A bare Unicode IDN is not an ASCII hostname and installs
    // nothing; the URL form is punycoded by URL parsing.
    assert!(rules("hunt münchen.de").is_empty());
    assert_eq!(
        rules("hunt https://münchen.de/"),
        vec!["=xn--mnchen-3ya.de"]
    );
    assert_eq!(
        rules("hunt https://münchen.example.com/"),
        vec!["=xn--mnchen-3ya.example.com"]
    );
}

#[test]
fn parser_hostname_syntax_boundaries() {
    for (text, expected) in [
        ("hunt a.example.com", vec!["=a.example.com"]),
        ("hunt a-b.example.com", vec!["=a-b.example.com"]),
        ("hunt example.technology", vec!["=example.technology"]),
        ("hunt a.b.c.d.example.com", vec!["=a.b.c.d.example.com"]),
    ] {
        assert_eq!(rules(text), expected, "{text}");
    }
    for text in [
        "hunt -bad.example.com",
        "hunt bad-.example.com",
        "hunt a_b.example.com",
        "hunt example.c",
        "hunt 1.2.3",
        "hunt notes.md",
        "hunt archive.zip",
        "hunt script.py",
        "hunt example.com.txt",
        "hunt example.com:8080",
        "hunt example.com/api",
        "hunt user@app.example.com",
        "hunt app.example.com?x=1",
        "hunt app..example.com",
    ] {
        assert!(rules(text).is_empty(), "{text}: {:?}", rules(text));
    }
}

#[test]
fn parser_exclusion_markers() {
    for marker in [
        "exclude",
        "excluding",
        "out of scope:",
        "out-of-scope:",
        "do not test",
        "never test",
        "not test",
        "stop hunting",
        "no longer test",
        "remove",
    ] {
        let text = format!("hunt app.example.com; {marker} admin.example.com");
        let parsed = parse_operator_instruction(&text);
        assert_eq!(parsed.in_scope, vec!["=app.example.com"], "{text}");
        assert_eq!(parsed.exclusions, vec!["=admin.example.com"], "{text}");
    }
}

#[test]
fn parser_exclusion_window_boundary_and_spill() {
    // The exclusion marker governs tokens whose preceding tail after
    // the marker is at most four words.
    let four = parse_operator_instruction(
        "hunt app.example.com; exclude the old admin host admin.example.com",
    );
    assert_eq!(four.exclusions, vec!["=admin.example.com"], "{four:?}");
    // Characterization: five words of tail and the marker no longer
    // governs the token, so it installs as in-scope.
    let five = parse_operator_instruction(
        "hunt app.example.com; exclude the very old admin host admin.example.com",
    );
    assert!(
        five.in_scope.contains(&"=admin.example.com".to_string()),
        "{five:?}"
    );
    // Characterization (fail-narrow spill): a target named shortly
    // after an excluded one is excluded too; one further away is not.
    let spill = parse_operator_instruction(
        "exclude admin.example.com, then hunt api.example.com and web.example.com",
    );
    assert_eq!(spill.in_scope, vec!["=web.example.com"], "{spill:?}");
    assert_eq!(
        spill.exclusions,
        vec!["=admin.example.com", "=api.example.com"],
        "{spill:?}"
    );
}

#[test]
fn parser_excluded_rule_never_also_installs() {
    for text in [
        "hunt app.example.com exclude app.example.com",
        "exclude app.example.com. Hunt app.example.com",
        "hunt *.example.com exclude *.example.com",
    ] {
        let parsed = parse_operator_instruction(text);
        assert!(parsed.in_scope.is_empty(), "{text}: {parsed:?}");
        assert_eq!(parsed.exclusions.len(), 1, "{text}: {parsed:?}");
    }
}

#[test]
fn parser_dedup_and_first_seen_order() {
    assert_eq!(
        rules("hunt api.example.com app.example.com api.example.com app.example.com"),
        vec!["=api.example.com", "=app.example.com"]
    );
    assert_eq!(
        rules("hunt *.example.com =app.example.com *.example.com"),
        vec!["*.example.com", "=app.example.com"]
    );
}

#[test]
fn parser_revocation_phrasing() {
    assert!(parse_operator_instruction("revoke the scope").revocation);
    assert!(parse_operator_instruction("remove app.example.com from scope").revocation);
    assert!(!parse_operator_instruction("remove the banner").revocation);
    assert!(!parse_operator_instruction("stop hunting app.example.com").revocation);
    // Quoted revocation is discussion, not an instruction.
    assert!(!parse_operator_instruction("he said \"revoke\"").revocation);
}

#[test]
fn parser_pacing_forms_and_bounds() {
    let parsed = parse_operator_instruction("hunt app.example.com rate 2 concurrency 1");
    assert_eq!(parsed.rate_rps, Some(2));
    assert_eq!(parsed.concurrency, Some(1));
    assert_eq!(
        parse_operator_instruction("hunt app.example.com at 5 rps").rate_rps,
        Some(5)
    );
    assert_eq!(
        parse_operator_instruction("hunt app.example.com rate: 3").rate_rps,
        Some(3)
    );
    assert_eq!(
        parse_operator_instruction("hunt app.example.com requests per second 7").rate_rps,
        Some(7)
    );
    assert_eq!(
        parse_operator_instruction("hunt app.example.com with 8 concurrent").concurrency,
        Some(8)
    );
    // Out-of-range pacing is ignored, not clamped into the grant.
    assert_eq!(
        parse_operator_instruction("hunt app.example.com rate 0").rate_rps,
        None
    );
    assert_eq!(
        parse_operator_instruction("hunt app.example.com rate 1001").rate_rps,
        None
    );
    assert_eq!(
        parse_operator_instruction("hunt app.example.com rate 1000").rate_rps,
        Some(1000)
    );
    assert_eq!(
        parse_operator_instruction("hunt app.example.com concurrency 0").concurrency,
        None
    );
    assert_eq!(
        parse_operator_instruction("hunt app.example.com, rate limiting matters").rate_rps,
        None
    );
}

#[test]
fn parser_empty_and_garbage_install_nothing() {
    for text in ["", "   ", "hunt", "!!!", "hunt the thing", "fix the bug"] {
        let parsed = parse_operator_instruction(text);
        assert!(!parsed.has_target(), "{text:?}: {parsed:?}");
        assert!(parsed.in_scope.is_empty(), "{text:?}");
        assert!(parsed.exclusions.is_empty(), "{text:?}");
        assert!(!parsed.revocation, "{text:?}");
    }
    // Exclusions alone are not a target.
    let parsed = parse_operator_instruction("exclude admin.example.com");
    assert!(!parsed.has_target());
    assert_eq!(parsed.exclusions, vec!["=admin.example.com"]);
}

// ---------------------------------------------------------------------------
// Published program scope parsing
// ---------------------------------------------------------------------------

#[test]
fn published_plain_asset_forms() {
    let parsed = parse_published_scope(
        r#"{"in_scope":["example.com","https://app.example.com/",
            "https://api.example.com/v1","*.example.org",
            "203.0.113.7","198.51.100.0/24"]}"#,
    )
    .unwrap();
    assert_eq!(
        parsed.in_scope,
        vec![
            // A published bare domain is the program's own declaration:
            // apex + subdomains, as published.
            "example.com",
            // A bare URL origin is the exact host.
            "=app.example.com",
            // A path-scoped asset stays a URL prefix.
            "https://api.example.com/v1",
            "*.example.org",
            "203.0.113.7",
            "198.51.100.0/24",
        ]
    );
    // `assets` alias and a nested `scope` object.
    let nested = parse_published_scope(
        r#"{"scope":{"assets":["example.com"],"exclusions":["admin.example.com"]}}"#,
    )
    .unwrap();
    assert_eq!(nested.in_scope, vec!["example.com"]);
    assert_eq!(nested.out_of_scope, vec!["admin.example.com"]);
}

#[test]
fn published_structured_scopes_eligibility_and_asset_types() {
    let parsed = parse_published_scope(
        r#"{"structured_scopes":[
            {"asset_identifier":"*.example.com","asset_type":"WILDCARD","eligible_for_submission":true},
            {"asset_identifier":"admin.example.com","asset_type":"URL","eligible_for_submission":false},
            {"asset_identifier":"api.example.com","asset_type":"url"},
            {"asset_identifier":"203.0.113.0/24","asset_type":"CIDR","eligible_for_submission":true},
            {"asset_identifier":"com.acme.app","asset_type":"GOOGLE_PLAY_APP_ID","eligible_for_submission":true},
            {"asset_identifier":"not a host at all","asset_type":"OTHER","eligible_for_submission":true},
            {"asset_type":"URL","eligible_for_submission":true}
        ]}"#,
    )
    .unwrap();
    assert_eq!(
        parsed.in_scope,
        vec!["*.example.com", "api.example.com", "203.0.113.0/24"]
    );
    assert_eq!(parsed.out_of_scope, vec!["admin.example.com"]);
}

#[test]
fn published_yeswehack_scope_types() {
    let parsed = parse_published_scope(
        r#"{"program":{"slug":"Acme"},"scopes":[
            {"scope":"*.example.com","scope_type":"web-application"},
            {"scope":"api.example.com","scope_type":"API"},
            {"scope":"admin.example.com","scope_type":"web-application","out_of_scope":true},
            {"scope":"com.acme.app","scope_type":"mobile-application"},
            {"scope":"hardware-serial-1","scope_type":"hardware"},
            {"scope":"plain.example.org"}
        ]}"#,
    )
    .unwrap();
    assert_eq!(
        parsed.program,
        Some(ProgramRef {
            platform: "yeswehack".to_string(),
            handle: "acme".to_string(),
        })
    );
    assert_eq!(
        parsed.in_scope,
        vec!["*.example.com", "api.example.com", "plain.example.org"]
    );
    assert_eq!(parsed.out_of_scope, vec!["admin.example.com"]);
}

#[test]
fn published_corrupt_documents_refuse_wholesale() {
    for text in [
        "{not json",
        "[]",
        "null",
        "42",
        "\"example.com\"",
        r#"{"in_scope":["exa mple.com"]}"#,
        // A bad exclusion refuses too: exclusions are never dropped.
        r#"{"in_scope":["example.com"],"out_of_scope":["exa mple.com"]}"#,
        r#"{"in_scope":["app.*.example.com"]}"#,
        r#"{"in_scope":["*example.com"]}"#,
        r#"{"in_scope":["app.example.com:8080"]}"#,
        r#"{"in_scope":["_dmarc.example.com"]}"#,
        r#"{"in_scope":["https://user:secret@app.example.com/api"]}"#,
        r#"{"in_scope":["https://app.example.com/api#frag"]}"#,
        r#"{"in_scope":["ftp://app.example.com/api"]}"#,
        r#"{"in_scope":[""]}"#,
        r#"{"structured_scopes":[{"asset_identifier":"exa mple.com","asset_type":"URL","eligible_for_submission":false}]}"#,
    ] {
        assert!(parse_published_scope(text).is_err(), "{text}");
    }
    let err = parse_published_scope(r#"{"in_scope":["exa mple.com"]}"#).unwrap_err();
    assert!(err.contains("refusing"), "{err}");
}

#[test]
fn published_only_exclusions_and_empty_document() {
    // Exclusions alone are a real declaration.
    let parsed = parse_published_scope(r#"{"out_of_scope":["admin.example.com"]}"#).unwrap();
    assert!(parsed.in_scope.is_empty());
    assert_eq!(parsed.out_of_scope, vec!["admin.example.com"]);
    // No enforceable assets at all refuses.
    assert!(parse_published_scope(r#"{"handle":"acme"}"#).is_err());
    assert!(parse_published_scope(r#"{"in_scope":[]}"#).is_err());
    // Non-string entries are filtered; with nothing left it refuses,
    // with a real rule beside them it parses that rule.
    assert!(parse_published_scope(r#"{"in_scope":[123,null]}"#).is_err());
    let parsed = parse_published_scope(r#"{"in_scope":[123,"example.com"]}"#).unwrap();
    assert_eq!(parsed.in_scope, vec!["example.com"]);
}

#[test]
fn published_duplicates_dedup_and_in_out_overlap_kept() {
    let parsed = parse_published_scope(
        r#"{"in_scope":["example.com","example.com","*.example.com"],
            "out_of_scope":["example.com","example.com"]}"#,
    )
    .unwrap();
    assert_eq!(parsed.in_scope, vec!["example.com", "*.example.com"]);
    // The overlap is kept in both lists; exclusions win at decision
    // time rather than being silently resolved here.
    assert_eq!(parsed.out_of_scope, vec!["example.com"]);
    assert!(!allowed(
        &parsed.in_scope,
        &parsed.out_of_scope,
        "https://app.example.com/"
    ));
}

#[test]
fn published_metadata_aliases_and_pacing_validation() {
    let parsed = parse_published_scope(
        r#"{"platform":"BugCrowd","slug":"ACME","in_scope":["example.com"],
            "excluded_classes":["dos","spam"],"rate_rps":3,"concurrency":2}"#,
    )
    .unwrap();
    assert_eq!(
        parsed.program,
        Some(ProgramRef {
            platform: "bugcrowd".to_string(),
            handle: "acme".to_string(),
        })
    );
    assert_eq!(parsed.excluded_vuln_classes, vec!["dos", "spam"]);
    assert_eq!(parsed.rate_rps, Some(3));
    assert_eq!(parsed.concurrency, Some(2));

    // Program as a bare string defaults the platform label.
    let parsed = parse_published_scope(r#"{"program":"acme","in_scope":["example.com"]}"#).unwrap();
    assert_eq!(parsed.program.as_ref().unwrap().platform, "hackerone");
    assert_eq!(parsed.program.as_ref().unwrap().handle, "acme");

    // Zero/negative/string/oversized pacing is ignored, never
    // installed as an unbounded or wrapped value.
    for text in [
        r#"{"in_scope":["example.com"],"max_rate_rps":0,"max_concurrent":0}"#,
        r#"{"in_scope":["example.com"],"max_rate_rps":-5}"#,
        r#"{"in_scope":["example.com"],"max_rate_rps":"5"}"#,
        r#"{"in_scope":["example.com"],"max_rate_rps":18446744073709551615}"#,
    ] {
        let parsed = parse_published_scope(text).unwrap();
        assert_eq!(parsed.rate_rps, None, "{text}");
    }
}

#[test]
fn published_snapshot_hash_is_deterministic_and_sensitive() {
    let text = r#"{"in_scope":["example.com"]}"#;
    let a = parse_published_scope(text).unwrap();
    let b = parse_published_scope(text).unwrap();
    assert_eq!(a.snapshot_hash, b.snapshot_hash);
    assert_eq!(a.snapshot_hash.len(), 64);
    assert!(
        a.snapshot_hash
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    );
    // Whitespace changes the document, so it changes the hash: the
    // hash is provenance for the exact snapshot, not the rule set.
    let spaced = parse_published_scope(r#"{ "in_scope": ["example.com"] }"#).unwrap();
    assert_ne!(a.snapshot_hash, spaced.snapshot_hash);
    let other = parse_published_scope(r#"{"in_scope":["example.org"]}"#).unwrap();
    assert_ne!(a.snapshot_hash, other.snapshot_hash);
}

// ---------------------------------------------------------------------------
// Containment intersection: never widened, exclusions win
// ---------------------------------------------------------------------------

#[test]
fn intersect_exact_inside_domain_and_wildcard() {
    let domain = published(&["example.com"], &[]);
    assert_eq!(
        intersect_rules(&["=app.example.com".into()], &domain),
        vec!["=app.example.com"]
    );
    assert_eq!(
        intersect_rules(&["=deep.api.example.com".into()], &domain),
        vec!["=deep.api.example.com"]
    );
    assert_eq!(
        intersect_rules(&["=example.com".into()], &domain),
        vec!["=example.com"]
    );
    for outside in ["=evil-example.com", "=example.com.evil.com", "=other.com"] {
        assert!(
            intersect_rules(&[outside.into()], &domain).is_empty(),
            "{outside}"
        );
    }
    let wildcard = published(&["*.example.com"], &[]);
    assert_eq!(
        intersect_rules(&["=deep.api.example.com".into()], &wildcard),
        vec!["=deep.api.example.com"]
    );
    // The apex is not a subdomain.
    assert!(intersect_rules(&["=example.com".into()], &wildcard).is_empty());
    assert!(intersect_rules(&["=evil-example.com".into()], &wildcard).is_empty());
}

#[test]
fn intersect_broader_user_rule_narrows_to_published() {
    // User names the domain; published scope is one subdomain.
    assert_eq!(
        intersect_rules(
            &["example.com".into()],
            &published(&["api.example.com"], &[])
        ),
        vec!["api.example.com"]
    );
    // User names the domain; published scope is subdomains only.
    assert_eq!(
        intersect_rules(&["example.com".into()], &published(&["*.example.com"], &[])),
        vec!["*.example.com"]
    );
    // User names the wildcard; published scope is one exact host.
    assert_eq!(
        intersect_rules(
            &["*.example.com".into()],
            &published(&["=app.example.com"], &[])
        ),
        vec!["=app.example.com"]
    );
    // A narrower user domain inside a broader published domain is
    // kept as named, not widened to the published rule.
    assert_eq!(
        intersect_rules(
            &["api.example.com".into()],
            &published(&["example.com"], &[])
        ),
        vec!["api.example.com"]
    );
    assert_eq!(
        intersect_rules(&["*.example.com".into()], &published(&["example.com"], &[])),
        vec!["*.example.com"]
    );
}

#[test]
fn intersect_exact_vs_exact_mismatch_installs_nothing() {
    // Neither exact host contains the other, so there is no
    // intersection to install: naming the apex does not reach a
    // published subdomain, and siblings do not reach each other.
    assert!(
        intersect_rules(
            &["=example.com".into()],
            &published(&["=app.example.com"], &[])
        )
        .is_empty()
    );
    assert!(
        intersect_rules(
            &["=app.example.com".into()],
            &published(&["=api.example.com"], &[])
        )
        .is_empty()
    );
    assert_eq!(
        intersect_rules(
            &["=app.example.com".into()],
            &published(&["=app.example.com"], &[])
        ),
        vec!["=app.example.com"]
    );
}

#[test]
fn intersect_url_prefix_containment() {
    let domain = published(&["example.com"], &[]);
    assert_eq!(
        intersect_rules(&["https://app.example.com/api".into()], &domain),
        vec!["https://app.example.com/api"]
    );
    // A domain claim against a URL-prefix grant narrows to the prefix.
    assert_eq!(
        intersect_rules(
            &["example.com".into()],
            &published(&["https://app.example.com/api"], &[])
        ),
        vec!["https://app.example.com/api"]
    );
    // Narrower path kept; broader path narrows to published.
    let prefix = published(&["https://app.example.com/api"], &[]);
    assert_eq!(
        intersect_rules(&["https://app.example.com/api/users".into()], &prefix),
        vec!["https://app.example.com/api/users"]
    );
    assert_eq!(
        intersect_rules(&["https://app.example.com/".into()], &prefix),
        vec!["https://app.example.com/api"]
    );
    // Scheme is part of the origin: https does not intersect http.
    assert!(
        intersect_rules(
            &["https://app.example.com/api".into()],
            &published(&["http://app.example.com/api"], &[])
        )
        .is_empty()
    );
    // A URL prefix on an outside host never intersects.
    assert!(intersect_rules(&["https://app.evil-example.com/api".into()], &domain).is_empty());
}

#[test]
fn intersect_ip_and_cidr_containment() {
    let cidr = published(&["203.0.113.0/24"], &[]);
    assert_eq!(
        intersect_rules(&["203.0.113.128/25".into()], &cidr),
        vec!["203.0.113.128/25"]
    );
    // A broader requested range narrows to the published range; it
    // is never credited by its network address alone.
    assert_eq!(
        intersect_rules(&["203.0.0.0/16".into()], &cidr),
        vec!["203.0.113.0/24"]
    );
    assert_eq!(
        intersect_rules(&["203.0.113.7".into()], &cidr),
        vec!["203.0.113.7"]
    );
    assert!(intersect_rules(&["203.0.114.7".into()], &cidr).is_empty());
    // Characterization: the instruction parser emits `=203.0.113.7`,
    // which parses as an exact-host pattern, and exact-host vs CIDR
    // containment is undecidable in `pattern_contains`, so a named IP
    // does not intersect a published CIDR range.
    assert!(intersect_rules(&["=203.0.113.7".into()], &cidr).is_empty());
    // Hostnames and addresses do not contain each other: resolution
    // could land anywhere, so containment is undecidable and refused.
    assert!(intersect_rules(&["example.com".into()], &cidr).is_empty());
    assert!(
        intersect_rules(
            &["203.0.113.0/24".into()],
            &published(&["example.com"], &[])
        )
        .is_empty()
    );
}

#[test]
fn intersect_multiple_rules_dedup_and_garbage() {
    let scope = published(&["example.com", "*.example.com"], &[]);
    // One named target inside, one outside: only the inside survives.
    assert_eq!(
        intersect_rules(&["=app.example.com".into(), "=other.com".into()], &scope),
        vec!["=app.example.com"]
    );
    // Contained in two published rules: installed once.
    let result = intersect_rules(&["=app.example.com".into()], &scope);
    assert_eq!(result.len(), 1, "{result:?}");
    // Unparseable user rules are skipped, not widened; unparseable
    // published rules (hand-built) are skipped the same way.
    assert_eq!(
        intersect_rules(&["not a rule!!".into(), "=app.example.com".into()], &scope),
        vec!["=app.example.com"]
    );
    let garbage_published = published(&["not a rule!!", "example.com"], &[]);
    assert_eq!(
        intersect_rules(&["=app.example.com".into()], &garbage_published),
        vec!["=app.example.com"]
    );
    // Program-only installs the published set as-is; an empty
    // published set intersects everything to nothing.
    assert_eq!(intersect_rules(&[], &scope), scope.in_scope);
    assert!(
        intersect_rules(
            &["=app.example.com".into()],
            &published(&[], &["admin.example.com"])
        )
        .is_empty()
    );
}

#[test]
fn intersect_result_is_always_contained_in_published() {
    // Never-widened property over a table of shapes: every rule the
    // intersection emits is pattern-contained in some published rule.
    let user_rules = [
        "example.com",
        "*.example.com",
        "=app.example.com",
        "=example.com",
        "api.example.com",
        "https://app.example.com/api",
        "203.0.113.0/25",
        "=203.0.113.7",
        "=other.com",
    ];
    let published_sets: Vec<Vec<&str>> = vec![
        vec!["example.com"],
        vec!["*.example.com"],
        vec!["=app.example.com"],
        vec!["api.example.com"],
        vec!["https://app.example.com/api"],
        vec!["203.0.113.0/24"],
        vec!["example.com", "203.0.113.0/24"],
    ];
    for set in &published_sets {
        let scope = published(set, &[]);
        for user in &user_rules {
            for emitted in intersect_rules(&[user.to_string()], &scope) {
                let emitted_pattern = ScopePattern::parse(&emitted)
                    .unwrap_or_else(|| panic!("emitted rule must parse: {emitted}"));
                assert!(
                    scope.in_scope.iter().any(|rule| {
                        ScopePattern::parse(rule)
                            .is_some_and(|p| pattern_contains(&p, &emitted_pattern))
                    }),
                    "user {user} vs published {set:?} emitted widened {emitted}"
                );
            }
        }
    }
}

#[test]
fn intersect_exclusions_win_at_decision_time() {
    // Intersection is about the in-scope set; the published exclusion
    // still wins when the installed policy decides.
    let scope = parse_published_scope(
        r#"{"in_scope":["*.example.com"],"out_of_scope":["admin.example.com"]}"#,
    )
    .unwrap();
    let rules = intersect_rules(
        &["=admin.example.com".into(), "=app.example.com".into()],
        &scope,
    );
    assert_eq!(rules, vec!["=admin.example.com", "=app.example.com"]);
    assert!(!allowed(
        &rules,
        &scope.out_of_scope,
        "https://admin.example.com/"
    ));
    assert!(allowed(
        &rules,
        &scope.out_of_scope,
        "https://app.example.com/"
    ));
}

// ---------------------------------------------------------------------------
// Provenance, expiry, and install outcomes
// ---------------------------------------------------------------------------

#[test]
fn grant_expiry_parsing_table() {
    assert_eq!(
        grant_expiry_unix("operator_instruction:abc:exp=123"),
        Some(123)
    );
    assert_eq!(
        grant_expiry_unix("operator_instruction:abc:exp=123+program:hackerone/acme"),
        Some(123)
    );
    assert_eq!(
        grant_expiry_unix("operator_instruction:abc:exp=-5"),
        Some(-5)
    );
    assert_eq!(grant_expiry_unix("operator_env:ALPHACODE_RUN_SCOPE"), None);
    assert_eq!(grant_expiry_unix("operator_instruction:abc"), None);
    assert_eq!(grant_expiry_unix("operator_instruction:abc:exp="), None);
    assert_eq!(grant_expiry_unix("operator_instruction:abc:exp=abc"), None);
    assert_eq!(grant_expiry_unix("exp=123"), None);
    // First expiry wins; trailing junk after digits is not part of it.
    assert_eq!(grant_expiry_unix("x:exp=10:exp=99"), Some(10));
    assert_eq!(grant_expiry_unix("x:exp=12x"), Some(12));
}

#[test]
fn grant_expired_boundary_and_no_expiry_never_expires() {
    let grant = ScopeGrant {
        source: "operator_instruction:abc:exp=1000".to_string(),
        summary: String::new(),
        granted_at: String::new(),
    };
    assert!(!grant_is_expired(&grant, 999));
    assert!(grant_is_expired(&grant, 1000));
    assert!(grant_is_expired(&grant, 1001));
    let operator = ScopeGrant {
        source: "operator_env:ALPHACODE_RUN_SCOPE".to_string(),
        summary: String::new(),
        granted_at: String::new(),
    };
    assert!(!grant_is_expired(&operator, i64::MAX - 1));
    assert_eq!(INSTRUCTION_GRANT_TTL_SECS, 12 * 3600);
}

#[test]
fn instruction_hash_properties() {
    let hash = instruction_hash("hunt app.example.com");
    assert_eq!(hash.len(), 64);
    assert_eq!(hash, instruction_hash("  hunt app.example.com  "));
    assert_eq!(hash, instruction_hash("hunt app.example.com"));
    assert_ne!(hash, instruction_hash("hunt api.example.com"));
    // SHA-256 of the empty string, the known constant.
    assert_eq!(
        instruction_hash(""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn install_exact_host_source_provenance_and_ttl_window() {
    let session = unique_session("ttl");
    clear_session_scope(&session);
    let before = chrono::Utc::now().timestamp();
    let outcome = install_scope_from_operator_instruction(
        &session,
        "bug bounty hunt https://app.example.com/login",
        None,
    );
    let after = chrono::Utc::now().timestamp();
    let InstallOutcome::Installed { rules, source } = outcome else {
        panic!("expected install, got {outcome:?}");
    };
    assert_eq!(rules, vec!["=app.example.com"]);
    assert!(source.starts_with("operator_instruction:"), "{source}");
    let expiry = grant_expiry_unix(&source).expect("expiry encoded in source");
    assert!(
        (before + INSTRUCTION_GRANT_TTL_SECS..=after + INSTRUCTION_GRANT_TTL_SECS)
            .contains(&expiry),
        "expiry {expiry} not 12h after install window {before}..={after}"
    );
    // The registry grant record carries the same source.
    let grant = session_scope_grant(&session).expect("grant recorded");
    assert_eq!(grant.source, source);
    assert!(!grant_is_expired(&grant, after));
    assert!(grant_is_expired(&grant, expiry));
    let policy = session_scope_policy(&session).expect("policy installed");
    assert!(matches!(
        decide(&policy, "https://app.example.com/"),
        ScopeDecision::Allowed { .. }
    ));
    assert!(!matches!(
        decide(&policy, "https://api.example.com/"),
        ScopeDecision::Allowed { .. }
    ));
    clear_session_scope(&session);
}

#[test]
fn install_no_target_and_program_unavailable_leave_no_policy() {
    let session = unique_session("notarget");
    clear_session_scope(&session);
    assert_eq!(
        install_scope_from_operator_instruction(&session, "fix the bug", None),
        InstallOutcome::NoTarget
    );
    assert!(session_scope_policy(&session).is_none());
    let outcome = install_scope_from_operator_instruction(
        &session,
        "start bugbounty hunting on https://bugcrowd.com/acme-depth-unavailable",
        None,
    );
    assert!(
        matches!(
            &outcome,
            InstallOutcome::ProgramScopeUnavailable { program }
                if program.platform == "bugcrowd" && program.handle == "acme-depth-unavailable"
        ),
        "{outcome:?}"
    );
    assert!(session_scope_policy(&session).is_none());
    clear_session_scope(&session);
}

#[test]
fn install_provisional_program_plus_host_labelled_unverified() {
    let session = unique_session("provisional");
    clear_session_scope(&session);
    let outcome = install_scope_from_operator_instruction(
        &session,
        "hunt https://hackerone.com/acme-depth-provisional target app.example.com",
        None,
    );
    let InstallOutcome::Installed { rules, source } = outcome else {
        panic!("expected provisional install, got {outcome:?}");
    };
    assert_eq!(rules, vec!["=app.example.com"]);
    assert!(
        source.contains("+program:hackerone/acme-depth-provisional"),
        "{source}"
    );
    assert!(source.contains("+program-unverified"), "{source}");
    clear_session_scope(&session);
}

#[test]
fn install_with_local_published_scope_intersects_and_excludes() {
    let dir = unique_temp_dir("intersect");
    std::fs::write(
        dir.join("program.json"),
        r#"{"handle":"acme","in_scope":["*.example.com"],
            "out_of_scope":["admin.example.com"],"max_rate_rps":3}"#,
    )
    .unwrap();
    let session = unique_session("intersect");
    clear_session_scope(&session);
    // The user also names an outside host: intersection drops it and
    // installs only the contained target.
    let outcome = install_scope_from_operator_instruction(
        &session,
        "bug bounty hunt app.example.com and other.com rate 2",
        Some(&dir),
    );
    let InstallOutcome::Installed { rules, source } = outcome else {
        panic!("expected install, got {outcome:?}");
    };
    assert_eq!(rules, vec!["=app.example.com"]);
    assert!(!source.contains("program-unverified"), "{source}");
    let policy = session_scope_policy(&session).expect("policy");
    // Rate is the minimum of user-stated, published, and default.
    assert_eq!(policy.max_rate_rps, 2);
    assert!(matches!(
        decide(&policy, "https://app.example.com/"),
        ScopeDecision::Allowed { .. }
    ));
    // Exact-host intersection: siblings and the excluded host refuse.
    assert!(!matches!(
        decide(&policy, "https://api.example.com/"),
        ScopeDecision::Allowed { .. }
    ));
    assert!(!matches!(
        decide(&policy, "https://admin.example.com/"),
        ScopeDecision::Allowed { .. }
    ));
    assert!(!matches!(
        decide(&policy, "https://other.com/"),
        ScopeDecision::Allowed { .. }
    ));
    clear_session_scope(&session);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn install_named_outside_published_scope_refused() {
    let dir = unique_temp_dir("outside");
    std::fs::write(
        dir.join("program.json"),
        r#"{"handle":"acme","in_scope":["*.example.com"]}"#,
    )
    .unwrap();
    let session = unique_session("outside");
    clear_session_scope(&session);
    let outcome =
        install_scope_from_operator_instruction(&session, "bug bounty hunt other.com", Some(&dir));
    assert!(
        matches!(&outcome, InstallOutcome::Refused { reason } if reason.contains("outside")),
        "{outcome:?}"
    );
    assert!(session_scope_policy(&session).is_none());
    clear_session_scope(&session);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn install_corrupt_local_scope_refused_without_fallthrough() {
    let dir = unique_temp_dir("corrupt");
    std::fs::write(dir.join("program.json"), "{not json").unwrap();
    // A good scope.json beside it must not rescue a corrupt
    // program.json: the first document found governs, loudly.
    std::fs::write(dir.join("scope.json"), r#"{"in_scope":["example.com"]}"#).unwrap();
    let session = unique_session("corrupt");
    clear_session_scope(&session);
    let outcome = install_scope_from_operator_instruction(
        &session,
        "bug bounty hunt app.example.com",
        Some(&dir),
    );
    assert!(
        matches!(&outcome, InstallOutcome::Refused { .. }),
        "{outcome:?}"
    );
    assert!(session_scope_policy(&session).is_none());
    clear_session_scope(&session);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn install_local_scope_search_locations() {
    for relative in ["hunt/program.json", ".alphacode/program.json", "scope.json"] {
        let dir = unique_temp_dir("locations");
        let path = dir.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"in_scope":["*.example.com"]}"#).unwrap();
        let session = unique_session("locations");
        clear_session_scope(&session);
        let outcome = install_scope_from_operator_instruction(
            &session,
            "bug bounty hunt app.example.com",
            Some(&dir),
        );
        assert!(
            matches!(&outcome, InstallOutcome::Installed { rules, .. }
                if rules == &vec!["=app.example.com".to_string()]),
            "{relative}: {outcome:?}"
        );
        clear_session_scope(&session);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn install_handle_mismatch_refused() {
    let dir = unique_temp_dir("mismatch");
    std::fs::write(
        dir.join("program.json"),
        r#"{"handle":"othercorp","in_scope":["*.example.com"]}"#,
    )
    .unwrap();
    let session = unique_session("mismatch");
    clear_session_scope(&session);
    let outcome = install_scope_from_operator_instruction(
        &session,
        "hunt https://hackerone.com/acme-depth-provisional target app.example.com",
        Some(&dir),
    );
    assert!(
        matches!(&outcome, InstallOutcome::Refused { reason } if reason.contains("mismatch")),
        "{outcome:?}"
    );
    assert!(session_scope_policy(&session).is_none());
    clear_session_scope(&session);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn install_program_only_with_local_scope_installs_published_set() {
    let dir = unique_temp_dir("programonly");
    std::fs::write(
        dir.join("program.json"),
        r#"{"handle":"acme","in_scope":["*.example.com"],
            "out_of_scope":["admin.example.com"]}"#,
    )
    .unwrap();
    let session = unique_session("programonly");
    clear_session_scope(&session);
    let outcome = install_scope_from_operator_instruction(
        &session,
        "start bugbounty hunting on https://hackerone.com/acme",
        Some(&dir),
    );
    let InstallOutcome::Installed { rules, .. } = outcome else {
        panic!("expected install, got {outcome:?}");
    };
    assert_eq!(rules, vec!["*.example.com"]);
    let policy = session_scope_policy(&session).expect("policy");
    assert!(matches!(
        decide(&policy, "https://deep.api.example.com/"),
        ScopeDecision::Allowed { .. }
    ));
    assert!(!matches!(
        decide(&policy, "https://example.com/"),
        ScopeDecision::Allowed { .. }
    ));
    assert!(!matches!(
        decide(&policy, "https://admin.example.com/"),
        ScopeDecision::Allowed { .. }
    ));
    clear_session_scope(&session);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn existing_operator_grant_never_widened_but_narrowed() {
    let session = unique_session("existing");
    clear_session_scope(&session);
    let granted =
        policy_from_lists_checked(&["=app.example.com".to_string()], &[], true, &[], 5, 4).unwrap();
    set_session_scope_with_grant(
        &session,
        granted.clone(),
        ScopeGrant::new("operator_env:ALPHACODE_RUN_SCOPE", &granted),
    );
    // Exclusion narrowing applies whoever granted; the widening half
    // of the same instruction is refused by keeping the grant.
    let outcome = install_scope_from_operator_instruction(
        &session,
        "bug bounty hunt api.example.com; exclude app.example.com",
        None,
    );
    assert!(
        matches!(&outcome, InstallOutcome::ExistingKept { .. }),
        "{outcome:?}"
    );
    let policy = session_scope_policy(&session).expect("policy kept");
    assert!(!matches!(
        decide(&policy, "https://app.example.com/"),
        ScopeDecision::Allowed { .. }
    ));
    assert!(!matches!(
        decide(&policy, "https://api.example.com/"),
        ScopeDecision::Allowed { .. }
    ));
    clear_session_scope(&session);
}

#[test]
fn expired_instruction_grant_renewed_only_by_fresh_instruction() {
    let session = unique_session("renewal");
    clear_session_scope(&session);
    let outcome =
        install_scope_from_operator_instruction(&session, "bug bounty hunt app.example.com", None);
    assert!(matches!(outcome, InstallOutcome::Installed { .. }));
    // Expire the grant in place, as the clock would.
    let policy = session_scope_policy(&session).expect("policy");
    set_session_scope_with_grant(
        &session,
        policy.clone(),
        ScopeGrant::new("operator_instruction:deadbeef:exp=1", &policy),
    );
    // A fresh genuine instruction renews from scratch: the expired
    // target is not unioned back in.
    let outcome =
        install_scope_from_operator_instruction(&session, "bug bounty hunt api.example.com", None);
    let InstallOutcome::Installed { rules, source } = outcome else {
        panic!("expected renewal install, got {outcome:?}");
    };
    assert_eq!(rules, vec!["=api.example.com"]);
    let expiry = grant_expiry_unix(&source).expect("expiry");
    assert!(expiry > chrono::Utc::now().timestamp());
    let policy = session_scope_policy(&session).expect("policy");
    assert!(!matches!(
        decide(&policy, "https://app.example.com/"),
        ScopeDecision::Allowed { .. }
    ));
    assert!(matches!(
        decide(&policy, "https://api.example.com/"),
        ScopeDecision::Allowed { .. }
    ));
    clear_session_scope(&session);
}

#[test]
fn expired_grant_not_cleared_by_no_target_instruction_characterization() {
    // Characterization: expiry is only evaluated once an instruction
    // carries a target or revocation, so a no-target turn leaves the
    // expired policy in the registry. Renewal still requires a fresh
    // genuine instruction; nothing here widens scope.
    let session = unique_session("expired-notarget");
    clear_session_scope(&session);
    let outcome =
        install_scope_from_operator_instruction(&session, "bug bounty hunt app.example.com", None);
    assert!(matches!(outcome, InstallOutcome::Installed { .. }));
    let policy = session_scope_policy(&session).expect("policy");
    set_session_scope_with_grant(
        &session,
        policy.clone(),
        ScopeGrant::new("operator_instruction:deadbeef:exp=1", &policy),
    );
    assert_eq!(
        install_scope_from_operator_instruction(&session, "fix the bug", None),
        InstallOutcome::NoTarget
    );
    assert!(session_scope_policy(&session).is_some());
    clear_session_scope(&session);
}

#[test]
fn revocation_clears_instruction_grant() {
    let session = unique_session("revoke");
    clear_session_scope(&session);
    let outcome =
        install_scope_from_operator_instruction(&session, "bug bounty hunt app.example.com", None);
    assert!(matches!(outcome, InstallOutcome::Installed { .. }));
    let outcome = install_scope_from_operator_instruction(&session, "revoke the scope", None);
    assert!(
        matches!(&outcome, InstallOutcome::Installed { rules, source }
            if rules.is_empty() && source == "operator_instruction:revoked"),
        "{outcome:?}"
    );
    assert!(session_scope_policy(&session).is_none());
    clear_session_scope(&session);
}

#[test]
fn second_instruction_extends_wildcard_grant_exactly() {
    let session = unique_session("extend-wildcard");
    clear_session_scope(&session);
    let outcome =
        install_scope_from_operator_instruction(&session, "bug bounty hunt *.example.com", None);
    assert!(matches!(outcome, InstallOutcome::Installed { .. }));
    let outcome = install_scope_from_operator_instruction(
        &session,
        "also hunt other.com in this bug bounty",
        None,
    );
    let InstallOutcome::Installed { rules, .. } = outcome else {
        panic!("expected extension, got {outcome:?}");
    };
    assert_eq!(rules, vec!["*.example.com", "=other.com"]);
    let policy = session_scope_policy(&session).expect("policy");
    assert!(matches!(
        decide(&policy, "https://api.example.com/"),
        ScopeDecision::Allowed { .. }
    ));
    assert!(matches!(
        decide(&policy, "https://other.com/"),
        ScopeDecision::Allowed { .. }
    ));
    assert!(!matches!(
        decide(&policy, "https://example.com/"),
        ScopeDecision::Allowed { .. }
    ));
    clear_session_scope(&session);
}

#[test]
fn second_instruction_extension_refused_for_describe_forms_characterization() {
    // Characterization of a real limitation: extension rebuilds the
    // union from `ScopePattern::describe()`, whose domain/IP/CIDR/
    // URL-prefix renderings do not re-validate, so extending those
    // grants refuses and keeps the original policy. Exact-host and
    // wildcard grants (previous tests) extend fine. Fail-closed:
    // nothing widens, but the operator must re-issue in one
    // instruction.
    for first in [
        "bug bounty hunt all subdomains of example.com",
        "bug bounty hunt 203.0.113.0/24",
    ] {
        let session = unique_session("extend-describe");
        clear_session_scope(&session);
        let outcome = install_scope_from_operator_instruction(&session, first, None);
        assert!(
            matches!(outcome, InstallOutcome::Installed { .. }),
            "{first}: {outcome:?}"
        );
        let outcome = install_scope_from_operator_instruction(
            &session,
            "also hunt other.com in this bug bounty",
            None,
        );
        assert!(
            matches!(&outcome, InstallOutcome::Refused { .. }),
            "{first}: {outcome:?}"
        );
        // Original policy is still the one enforced.
        let policy = session_scope_policy(&session).expect("original policy kept");
        assert!(!matches!(
            decide(&policy, "https://other.com/"),
            ScopeDecision::Allowed { .. }
        ));
        clear_session_scope(&session);
    }
}

#[test]
fn install_pacing_is_min_of_user_published_and_default() {
    // No pacing stated: defaults govern.
    let session = unique_session("pacing-default");
    clear_session_scope(&session);
    let outcome =
        install_scope_from_operator_instruction(&session, "bug bounty hunt app.example.com", None);
    assert!(matches!(outcome, InstallOutcome::Installed { .. }));
    let policy = session_scope_policy(&session).expect("policy");
    assert_eq!(policy.max_rate_rps, DEFAULT_RATE_RPS);
    assert_eq!(policy.max_concurrent, DEFAULT_CONCURRENCY);
    clear_session_scope(&session);

    // A user rate above the default is still capped by the minimum.
    let session = unique_session("pacing-cap");
    clear_session_scope(&session);
    let outcome = install_scope_from_operator_instruction(
        &session,
        "bug bounty hunt app.example.com rate 100 concurrency 100",
        None,
    );
    assert!(matches!(outcome, InstallOutcome::Installed { .. }));
    let policy = session_scope_policy(&session).expect("policy");
    assert_eq!(policy.max_rate_rps, DEFAULT_RATE_RPS);
    assert_eq!(policy.max_concurrent, DEFAULT_CONCURRENCY);
    clear_session_scope(&session);
}

// ---------------------------------------------------------------------------
// Program scorer, shortlist commit, and rotation queue
// ---------------------------------------------------------------------------

#[test]
fn scorer_exact_weights_and_asset_cap() {
    assert_eq!(score_program(false, 0, false, false, None, false), 0.0);
    assert_eq!(score_program(true, 0, false, false, None, false), 30.0);
    assert_eq!(score_program(false, 10, false, false, None, false), 6.0);
    assert_eq!(score_program(false, 0, true, false, None, false), 15.0);
    assert_eq!(score_program(false, 0, false, true, None, false), 10.0);
    assert_eq!(score_program(false, 0, false, false, None, true), 10.0);
    // Asset count is capped at 50: breadth past that adds nothing.
    assert_eq!(
        score_program(false, 50, false, false, None, false),
        score_program(false, 500, false, false, None, false)
    );
    assert_eq!(score_program(false, 50, false, false, None, false), 30.0);
    // Maximum: paid + capped assets + wildcard + API + self-register
    // + fast response.
    assert_eq!(score_program(true, 50, true, true, Some(1), true), 105.0);
}

#[test]
fn scorer_response_boundaries_and_monotonicity() {
    assert_eq!(score_program(false, 0, false, false, Some(0), false), 10.0);
    assert_eq!(score_program(false, 0, false, false, Some(14), false), 10.0);
    assert_eq!(score_program(false, 0, false, false, Some(15), false), 4.0);
    assert_eq!(score_program(false, 0, false, false, Some(30), false), 4.0);
    assert_eq!(score_program(false, 0, false, false, Some(31), false), 0.0);
    assert_eq!(score_program(false, 0, false, false, None, false), 0.0);
    // More assets never lowers the score; each positive signal helps.
    let mut previous = f64::NEG_INFINITY;
    for assets in [0usize, 1, 5, 10, 25, 49, 50, 51, 100] {
        let score = score_program(true, assets, false, false, None, false);
        assert!(score >= previous, "assets {assets}");
        previous = score;
    }
    assert!(
        score_program(true, 5, true, false, None, false)
            > score_program(true, 5, false, false, None, false)
    );
}

#[test]
fn scorer_determinism_and_ordering() {
    let inputs = [
        (true, 20usize, true, true, Some(7u32), true),
        (true, 20, true, true, Some(7), true),
        (false, 1, false, false, Some(90), false),
        (true, 0, false, false, None, false),
        (false, 50, true, false, Some(14), false),
    ];
    let scores: Vec<f64> = inputs
        .iter()
        .map(|(paid, assets, wild, api, days, self_reg)| {
            score_program(*paid, *assets, *wild, *api, *days, *self_reg)
        })
        .collect();
    // Deterministic: recomputation is bit-identical.
    for (input, score) in inputs.iter().zip(&scores) {
        assert_eq!(
            score_program(input.0, input.1, input.2, input.3, input.4, input.5),
            *score
        );
    }
    assert_eq!(scores[0], scores[1]);
    assert!(scores[0] > scores[4]);
    assert!(scores[4] > scores[3]);
    assert!(scores[3] > scores[2]);
}

#[test]
fn commit_shortlist_truncates_picks_and_keeps_tie_order() {
    let session = unique_session("commit");
    let mut candidates: Vec<ProgramQueueEntry> = (0..10)
        .map(|i| queue_entry(&format!("prog{i}"), (10 - i) as f64))
        .collect();
    // Two tied entries behind the leader keep their input order
    // (the sort is stable and ties are not re-broken by handle).
    candidates[1].score = 50.0;
    candidates[2].score = 50.0;
    candidates[0].score = 90.0;
    let pick = commit_program_shortlist(&session, candidates).expect("pick");
    assert_eq!(pick.program.handle, "prog0");
    assert_eq!(pick.status, ProgramStatus::Active);
    let mut queue = load_program_queue(&session);
    if queue.is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(50));
        queue = load_program_queue(&session);
    }
    assert_eq!(queue.len(), 8, "shortlist truncates to 8");
    assert_eq!(queue[0].status, ProgramStatus::Active);
    assert_eq!(queue[1].program.handle, "prog1");
    assert_eq!(queue[2].program.handle, "prog2");
    assert!(
        queue[1..]
            .iter()
            .all(|entry| entry.status == ProgramStatus::Queued)
    );
    assert_eq!(programs_remaining(&session), 7);
}

#[test]
fn commit_shortlist_empty_and_single() {
    let session = unique_session("commit-empty");
    assert!(commit_program_shortlist(&session, Vec::new()).is_none());
    assert_eq!(programs_remaining(&session), 0);
    let pick =
        commit_program_shortlist(&session, vec![queue_entry("only", 1.0)]).expect("single pick");
    assert_eq!(pick.program.handle, "only");
    assert_eq!(pick.status, ProgramStatus::Active);
    assert_eq!(programs_remaining(&session), 0);
}

#[test]
fn rotate_parks_then_exhausts_until_none_left() {
    let session = unique_session("rotate");
    let pick = commit_program_shortlist(
        &session,
        vec![
            queue_entry("first", 30.0),
            queue_entry("second", 20.0),
            queue_entry("third", 10.0),
        ],
    )
    .expect("pick");
    assert_eq!(pick.program.handle, "first");
    // Parked cells > 0: auth-parked, with the cell count recorded.
    let next = rotate_program(&session, 3).expect("second activates");
    assert_eq!(next.program.handle, "second");
    assert_eq!(next.status, ProgramStatus::Active);
    let queue = load_program_queue(&session);
    assert_eq!(queue[0].status, ProgramStatus::ParkedAuth);
    assert_eq!(queue[0].parked_cells, 3);
    assert_eq!(programs_remaining(&session), 1);
    // No parked cells: exhausted.
    let next = rotate_program(&session, 0).expect("third activates");
    assert_eq!(next.program.handle, "third");
    let queue = load_program_queue(&session);
    assert_eq!(queue[1].status, ProgramStatus::Exhausted);
    assert_eq!(queue[1].parked_cells, 0);
    assert_eq!(programs_remaining(&session), 0);
    // Rotating past the end activates nothing and parks the last one.
    assert!(rotate_program(&session, 0).is_none());
    let queue = load_program_queue(&session);
    assert_eq!(queue[2].status, ProgramStatus::Exhausted);
    // Rotating an unknown session is a no-op, not a panic.
    assert!(rotate_program(&unique_session("rotate-unknown"), 0).is_none());
}

#[test]
fn queue_save_load_roundtrip_and_corrupt_file_is_empty() {
    let session = unique_session("queue-roundtrip");
    let mut parked = queue_entry("parked", 12.5);
    parked.status = ProgramStatus::ParkedAuth;
    parked.parked_cells = 4;
    parked.scope_ref = Some("program.json".to_string());
    let mut done = queue_entry("done", 1.0);
    done.status = ProgramStatus::Done;
    save_program_queue(&session, &[parked, queue_entry("queued", 9.0), done]).expect("save queue");
    let queue = load_program_queue(&session);
    assert_eq!(queue.len(), 3);
    assert_eq!(queue[0].program.handle, "parked");
    assert_eq!(queue[0].status, ProgramStatus::ParkedAuth);
    assert_eq!(queue[0].parked_cells, 4);
    assert_eq!(queue[0].scope_ref.as_deref(), Some("program.json"));
    assert_eq!(queue[0].score, 12.5);
    assert_eq!(queue[2].status, ProgramStatus::Done);
    // Only Queued entries count as remaining.
    assert_eq!(programs_remaining(&session), 1);
    // A corrupt queue file loads as empty rather than wedging the
    // rotation; the next commit rewrites it.
    let dir = crate::engagement_runtime::hunt_directory(&session).expect("hunt dir");
    std::fs::write(dir.join("program-queue.json"), "{corrupt").unwrap();
    assert!(load_program_queue(&session).is_empty());
    assert_eq!(programs_remaining(&session), 0);
}

#[test]
fn program_directory_document_shapes() {
    // Plain array.
    let entries =
        parse_program_directory("hackerone", r#"[{"handle":" Acme "},{"slug":"beta"},{}]"#)
            .unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].program.handle, "acme");
    assert_eq!(entries[0].program.platform, "hackerone");
    assert_eq!(entries[1].program.handle, "beta");
    assert_eq!(entries[0].status, ProgramStatus::Queued);
    // Wrapped shapes.
    for key in ["programs", "items", "data", "opportunities"] {
        let text = format!(r#"{{"{key}":[{{"handle":"acme"}}]}}"#);
        let entries = parse_program_directory("yeswehack", &text).unwrap();
        assert_eq!(entries.len(), 1, "{key}");
        assert_eq!(entries[0].program.platform, "yeswehack");
    }
    // Platform label is normalized; unusable documents are empty,
    // malformed JSON is an error.
    let entries = parse_program_directory("HackerOne", r#"[{"handle":"acme"}]"#).unwrap();
    assert_eq!(entries[0].program.platform, "hackerone");
    assert!(
        parse_program_directory("hackerone", "42")
            .unwrap()
            .is_empty()
    );
    assert!(
        parse_program_directory("hackerone", r#"{"unknown":[]}"#)
            .unwrap()
            .is_empty()
    );
    assert!(parse_program_directory("hackerone", "{bad").is_err());
}

#[test]
fn program_directory_scoring_inputs() {
    let entries = parse_program_directory(
        "hackerone",
        r#"{"data":[
            {"attributes":{"handle":"strong","offers_bounties":true,
                "average_time_to_first_program_response":7,
                "api_exposure":true,"self_registration":true,
                "structured_scopes":[{"asset_identifier":"*.example.com"},
                                     {"asset_identifier":"api.example.com"}]}},
            {"attributes":{"handle":"counted","paid":true,"asset_count":10,
                "response_days":20}},
            {"handle":"flat","bounty":true,
                "scopes":[{"scope":"*.example.org"}]}
        ]}"#,
    )
    .unwrap();
    assert_eq!(entries.len(), 3);
    let strong = &entries[0];
    assert_eq!(
        strong.score,
        score_program(true, 2, true, true, Some(7), true)
    );
    let counted = &entries[1];
    assert_eq!(
        counted.score,
        score_program(true, 10, false, false, Some(20), false)
    );
    let flat = &entries[2];
    assert_eq!(flat.score, score_program(true, 1, true, false, None, false));
    assert!(strong.score > counted.score);
}

#[test]
fn program_scope_url_fixed_hosts_and_handle_validation() {
    let program = |platform: &str, handle: &str| ProgramRef {
        platform: platform.to_string(),
        handle: handle.to_string(),
    };
    assert_eq!(
        program_scope_url(&program("hackerone", "acme")).as_deref(),
        Some("https://hackerone.com/programs/acme/structured_scopes.json")
    );
    assert_eq!(
        program_scope_url(&program("yeswehack", "acme")).as_deref(),
        Some("https://api.yeswehack.com/programs/acme")
    );
    // No known public endpoint: no URL is invented.
    assert!(program_scope_url(&program("bugcrowd", "acme")).is_none());
    assert!(program_scope_url(&program("intigriti", "acme")).is_none());
    assert!(program_scope_url(&program("HackerOne", "acme")).is_none());
    // Handles that could escape the fixed path are refused outright.
    for handle in [
        "", "../etc", "a/b", "a b", "a.b", "a?x=1", "a#frag", "acme%2f",
    ] {
        assert!(
            program_scope_url(&program("hackerone", handle)).is_none(),
            "{handle:?}"
        );
    }
    assert_eq!(
        program_scope_url(&program("hackerone", "acme-corp_1")).as_deref(),
        Some("https://hackerone.com/programs/acme-corp_1/structured_scopes.json")
    );
}
