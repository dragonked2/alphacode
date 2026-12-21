//! Claim checker: verifies factual claims in the final report against session
//! tool history and filesystem state.
//!
//! "Never claim success without evidence" becomes a runtime check, not a hope.
//! The claim checker parses the final report for factual claims (files changed,
//! tests run, vulns confirmed) and checks what can be mechanically established.
//! Matching HTTP evidence alone cannot confirm a security vulnerability.
//!
//! # Fail-closed
//!
//! This module was originally a coding-task verifier and was being pointed at
//! security findings, where three of its five claim types were stubs that
//! returned `verified: true` unconditionally. "Found SQLi in `/search`" was
//! therefore marked verified whether or not a request had ever been sent.
//!
//! Verification here is **fail-closed**: a claim that cannot be checked
//! against real evidence is *not* verified, and the result says which evidence
//! was missing. There is no path through this file that returns `true` without
//! something having been observed.
//!
//! # Where the evidence comes from
//!
//! [`SessionEvidence`] is built from the session transcript — the
//! `ToolUse`/`ToolResult` pairs the agent actually produced. A claim is
//! verified only against exchanges in that transcript, so the agent cannot
//! assert a result it never observed.

use std::path::Path;

use crate::alphacode_message_types::ContentBlock;
use crate::alphacode_security_core::finding::Finding;
use crate::alphacode_security_core::flag_provenance::extract_flag_tokens;
use crate::alphacode_security_core::proof::{
    FlagClaim, HttpExchange, ProofObject, ProofVerdict, StatusClass, annotate_unproven_flags,
    audit_flag_claims, describe_verdict,
};

/// Bounds for one claim-check pass. A long hunt's report and evidence must
/// not make the acceptance gate itself unbounded work.
pub const MAX_CLAIMS_PER_REPORT: usize = 256;
pub const MAX_PROOFS_PER_REPORT: usize = 64;

/// Tools whose results can contain a real HTTP request/response exchange.
///
/// `httpflow` is Alphacode's own HTTP tool; the others are common recon tools
/// that emit a raw response when used with a manual probe. A tool is listed
/// here only if its output can be parsed back into an exchange — an
/// unparseable result yields no exchange and therefore no verification.
const HTTP_EVIDENCE_TOOLS: &[&str] = &["httpflow", "curl", "wget", "httpx", "burp", "request"];

/// A factual claim extracted from the final report.
#[derive(Debug, Clone)]
pub struct Claim {
    /// The raw claim text from the report.
    pub text: String,
    /// The type of claim.
    pub claim_type: ClaimType,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub enum ClaimType {
    /// "file X was modified/created"
    FileModified(String),
    /// "test Y passed"
    TestPassed(String),
    /// "command Z returned exit code 0"
    CommandSucceeded(String),
    /// "HTTP status N was observed"
    HttpStatus(u16),
    /// "vulnerability X was confirmed"
    VulnerabilityConfirmed(String),
    /// Class-wide absence cannot be established by a finite endpoint sample.
    /// Also carries single-source negative verdicts ("API unreachable",
    /// "no content", "endpoint does not exist"): an absence claim about
    /// a host, which verifies only with corroboration from at least
    /// two independent channels and no channel that reached it.
    SecurityAbsence,
    /// A "finding(s)" heading/label/count in an engagement report. The
    /// label is itself a claim: it must map to recorded findings passing
    /// `Finding::is_reportable`, or the dead ends under it are being
    /// laundered into findings by typography. Carries the claimed count
    /// when the label states one (`"4 findings"`), else `None`.
    FindingLabel(Option<usize>),
    /// A `FLAG{...}` token asserted in the report. The token itself is
    /// the claim: it verifies only if the exact string appears in a
    /// recorded response/tool output. This check used to exist only
    /// inside proof evaluation at finalize, so a flag invented in
    /// report prose (pattern-completed from a class/object name) was
    /// never audited at claim time at all.
    FlagClaim(String),
    /// Generic claim that can't be mechanically verified.
    Generic,
}

/// Result of checking a single claim.
#[derive(Debug, Clone)]
pub struct ClaimCheckResult {
    pub claim: Claim,
    pub verified: bool,
    pub evidence: String,
    /// Structured proof backing the verdict, for report-quality claims.
    pub proof: Option<ProofVerdict>,
}

impl ClaimCheckResult {
    fn verified(claim: &Claim, evidence: String) -> Self {
        Self {
            claim: claim.clone(),
            verified: true,
            evidence,
            proof: None,
        }
    }

    fn unverified(claim: &Claim, evidence: impl Into<String>) -> Self {
        Self {
            claim: claim.clone(),
            verified: false,
            evidence: evidence.into(),
            proof: None,
        }
    }

    fn with_proof(
        claim: &Claim,
        verified: bool,
        evidence: String,
        proof: Option<ProofVerdict>,
    ) -> Self {
        Self {
            claim: claim.clone(),
            verified,
            evidence,
            proof,
        }
    }
}

/// What the session actually did, as reconstructed from its transcript, plus
/// the proof objects the report itself declares.
///
/// This is the only source of truth a security claim is checked against.
/// Observed exchanges come from the transcript; declared proofs come from the
/// report. A claim verifies only when the two agree.
#[derive(Debug, Clone, Default)]
pub struct SessionEvidence {
    /// Real HTTP exchanges observed, in transcript order.
    pub exchanges: Vec<HttpExchange>,
    /// Tool calls made, as `tool_name` -> number of calls.
    pub tool_calls: Vec<(String, usize)>,
    /// Commands whose output shows a successful exit.
    pub succeeded_commands: Vec<String>,
    /// Tests whose output shows a pass.
    pub passed_tests: Vec<String>,
    /// Files targeted by successful mutation tool calls.
    pub modified_files: Vec<String>,
    /// Structured proofs declared by the report, matched to claims below.
    pub proofs: Vec<ProofObject>,
    /// Findings recorded in the durable engagement state. A "finding(s)"
    /// label in the report verifies only against these, and only those
    /// passing `is_reportable` against the observed exchanges count.
    pub findings: Vec<Finding>,
    /// Recorded tool-output texts that are evidence-bearing (script
    /// solves, scanners, network tools). Exchange recording only ever
    /// covered httpflow/raw-http/curl-wget, so a flag printed by a
    /// python solve existed in no corpus and could neither be proven
    /// nor distinguished from an invented one. File-authoring/reading
    /// results are excluded (see `tool_output_is_evidence`): the agent
    /// writing an invented flag into findings.md and reading it back
    /// must not launder it into provenance.
    pub recorded_texts: Vec<String>,
    /// Bounded observations per independent channel family
    /// (`browser`, `fetch`, `direct-http`, `shell-http`, `dns`),
    /// for corroborating negative verdicts. Two tools on the same
    /// network path are one channel: a shell HTTP client timing
    /// out says nothing about what a browser or a server-side
    /// fetch would see, and the measured failure was exactly that
    /// inference ("API unreachable" from one client's timeout
    /// while a browser reached the host).
    pub channel_observations: Vec<ChannelObservation>,
}

/// One bounded observation from one channel family.
#[derive(Debug, Clone)]
pub struct ChannelObservation {
    /// Independent channel family, see [`channel_family`].
    pub channel: String,
    /// Input hint (URL/command) plus bounded output text.
    pub text: String,
}

/// Map a tool to its independent channel family for reachability
/// corroboration. `None` for tools that observe nothing about a
/// host. Families are network paths, not tool names: direct and
/// shell HTTP share the local egress but differ in client stack,
/// while browser and server-side fetch differ in both.
fn channel_family(tool_name: &str) -> Option<&'static str> {
    let tool = tool_name
        .split(':')
        .next()
        .unwrap_or(tool_name)
        .to_ascii_lowercase();
    match tool.as_str() {
        "browser" => Some("browser"),
        "webfetch" => Some("fetch"),
        "httpflow" | "http" | "request" | "burp" => Some("direct-http"),
        "bash" | "curl" | "wget" | "httpx" => Some("shell-http"),
        "dnsx" | "subfinder" => Some("dns"),
        _ => None,
    }
}

/// Tools whose output is the agent's own authored/echoed content, not
/// an observation of the target. Their results never enter the flag
/// provenance corpus.
fn tool_output_is_evidence(tool_name: &str, input: &serde_json::Value) -> bool {
    if matches!(
        tool_name,
        "write" | "edit" | "multiedit" | "apply_patch" | "todo" | "memory" | "skill_manage"
    ) {
        return false;
    }
    // Reading back the findings ledger (agent-authored) is not target
    // evidence, whatever tool does it.
    let path = input
        .get("file_path")
        .or_else(|| input.get("path"))
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .replace('\\', "/")
        .to_ascii_lowercase();
    !path.ends_with("findings.md") && !path.ends_with("hunt.md") && !path.ends_with("challenge.md")
}

/// Bounds for the recorded-text corpus: enough for flag provenance,
/// never an unbounded transcript copy.
const MAX_RECORDED_TEXTS: usize = 512;
const MAX_RECORDED_TEXT_CHARS: usize = 16_384;
const MAX_CHANNEL_OBSERVATIONS: usize = 256;
const MAX_CHANNEL_OBSERVATION_CHARS: usize = 2_048;

impl SessionEvidence {
    /// Reconstruct observed evidence from the session transcript.
    ///
    /// `ToolUse` blocks carry the arguments, `ToolResult` blocks carry the
    /// output; the two are joined by `tool_use_id`. Anything that cannot be
    /// joined, or whose output does not parse, contributes nothing — an
    /// incomplete history verifies less, never more.
    pub fn from_messages(messages: &[crate::alphacode_session_types::StoredMessage]) -> Self {
        use std::collections::HashMap;

        let mut inputs: HashMap<String, (String, serde_json::Value)> = HashMap::new();
        let mut evidence = SessionEvidence::default();
        let mut call_counts: HashMap<String, usize> = HashMap::new();
        let mut latest_tests = std::collections::BTreeMap::<String, Vec<String>>::new();

        for message in messages {
            for block in &message.content {
                if let ContentBlock::ToolUse {
                    id, name, input, ..
                } = block
                {
                    let name = crate::alphacode_tool_types::resolve_tool_name(name);
                    if matches!(name, "write" | "edit" | "multiedit" | "apply_patch") {
                        // A partial or interrupted edit can change the artifacts.
                        // Earlier checks establish only the previous state.
                        evidence.succeeded_commands.clear();
                        latest_tests.clear();
                    }
                    if name == "bash"
                        && let Some(cmd) = input.get("command").and_then(|v| v.as_str())
                    {
                        // Revoke even when the latest attempt is interrupted
                        // and never produces a matching result.
                        evidence.succeeded_commands.retain(|prior| prior != cmd);
                        latest_tests.remove(cmd);
                    }
                    inputs.insert(id.clone(), (name.to_string(), input.clone()));
                    continue;
                }
                let ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } = block
                else {
                    continue;
                };
                let Some((tool_name, input)) = inputs.remove(tool_use_id) else {
                    continue;
                };
                *call_counts.entry(tool_name.clone()).or_insert(0) += 1;

                if !is_error.unwrap_or(false)
                    && ["write", "edit", "multiedit"]
                        .iter()
                        .any(|name| tool_name.eq_ignore_ascii_case(name))
                    && let Some(path) = input.get("file_path").and_then(|value| value.as_str())
                {
                    evidence.modified_files.push(path.to_string());
                }

                if tool_name == "bash"
                    && let Some(cmd) = input.get("command").and_then(|v| v.as_str())
                {
                    evidence.succeeded_commands.retain(|prior| prior != cmd);
                    latest_tests.remove(cmd);
                    if !is_error.unwrap_or(false) {
                        if indicates_success(content) {
                            evidence.succeeded_commands.push(cmd.to_string());
                        }
                        latest_tests.insert(cmd.to_string(), passed_tests(content));
                    }
                }

                if HTTP_EVIDENCE_TOOLS
                    .iter()
                    .any(|t| tool_name.eq_ignore_ascii_case(t))
                    && let Some(exchange) =
                        HttpExchange::parse_http_transcript(&tool_name, &input, content)
                {
                    evidence.exchanges.push(exchange);
                }

                if !is_error.unwrap_or(false)
                    && tool_output_is_evidence(&tool_name, &input)
                    && evidence.recorded_texts.len() < MAX_RECORDED_TEXTS
                    && content.contains("FLAG{")
                {
                    evidence
                        .recorded_texts
                        .push(content.chars().take(MAX_RECORDED_TEXT_CHARS).collect());
                }

                // Channel observations for negative-verdict
                // corroboration. Error results count: a timeout is
                // precisely the single-channel failure evidence a
                // claim of "unreachable" rests on. Authored-content
                // tools never enter (same gate as flag provenance).
                if let Some(channel) = channel_family(&tool_name)
                    && tool_output_is_evidence(&tool_name, &input)
                    && evidence.channel_observations.len() < MAX_CHANNEL_OBSERVATIONS
                {
                    let hint = input
                        .get("url")
                        .or_else(|| input.get("command"))
                        .and_then(|value| value.as_str())
                        .unwrap_or_default();
                    let text: String = format!("{hint} {content}")
                        .chars()
                        .take(MAX_CHANNEL_OBSERVATION_CHARS)
                        .collect();
                    evidence.channel_observations.push(ChannelObservation {
                        channel: channel.to_string(),
                        text,
                    });
                }
            }
        }

        evidence.tool_calls = call_counts.into_iter().collect();
        evidence.tool_calls.sort();
        evidence.passed_tests = latest_tests.into_values().flatten().collect();
        evidence.passed_tests.sort();
        evidence.passed_tests.dedup();
        evidence
    }

    /// Was this status code actually observed on this URL?
    ///
    /// Matching on URL as well as status stops "we saw a 403 somewhere" from
    /// standing in for "we saw a 403 *there*".
    /// Every recorded text a claimed flag may legitimately appear in:
    /// exchange bodies/header values plus evidence-bearing tool output
    /// (script solves included).
    pub fn flag_corpus(&self) -> Vec<&str> {
        self.exchanges
            .iter()
            .flat_map(|exchange| {
                exchange.response_body.as_deref().into_iter().chain(
                    exchange
                        .response_headers
                        .iter()
                        .map(|(_, value)| value.as_str()),
                )
            })
            .chain(self.recorded_texts.iter().map(String::as_str))
            .collect()
    }

    /// Audit every flag claimed in `text` against this evidence.
    pub fn audit_flags(&self, text: &str) -> Vec<FlagClaim> {
        audit_flag_claims(text, &self.flag_corpus())
    }

    pub fn observed_status(&self, url_hint: Option<&str>, status: u16) -> bool {
        self.exchanges.iter().any(|exchange| {
            exchange.status == status
                && url_hint.is_none_or(|hint| {
                    let hint = hint.trim().to_ascii_lowercase();
                    !hint.is_empty() && exchange.url.to_ascii_lowercase().contains(&hint)
                })
        })
    }
}

/// Does this tool output indicate a successful exit?
///
/// Deliberately conservative: only an explicit success marker counts. Empty
/// output from a command is *not* success, because "the command printed
/// nothing" and "the command failed silently" are indistinguishable here.
fn indicates_success(output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    let failed = [
        "exit code 1",
        "exit code: 1",
        "exit status 1",
        "error:",
        "command failed",
        "traceback (most recent call last)",
        "no such file or directory",
        "permission denied",
    ];
    if failed.iter().any(|marker| lower.contains(marker)) {
        return false;
    }
    output.lines().rev().find_map(|line| {
        let lower = line.trim().to_ascii_lowercase();
        [
            "exit code:",
            "exit code",
            "exit status",
            "process exited with",
        ]
        .iter()
        .filter_map(|prefix| lower.strip_prefix(prefix))
        .find_map(|code| code.trim().parse::<i32>().ok())
    }) == Some(0)
}

/// Extract test names whose output shows them passing.
fn passed_tests(output: &str) -> Vec<String> {
    let mut passed = Vec::new();
    for line in output.lines() {
        let Some(rest) = line.trim().strip_prefix("test ") else {
            continue;
        };
        let Some(name) = rest.strip_suffix(" ... ok") else {
            continue;
        };
        if !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | ':' | '-'))
        {
            passed.push(name.to_string());
        }
    }
    passed
}

/// Parse claims from the final report text.
pub fn extract_claims(report: &str) -> Vec<Claim> {
    let mut claims = Vec::new();

    for line in report.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        let lower = line.to_ascii_lowercase();
        // Flag tokens are claims in their own right, wherever they
        // appear — including inside a findings list that no other
        // extractor would flag. Lines already carrying the UNPROVEN
        // annotation, or discussing an example flag, are not capture
        // claims and are not re-audited.
        if !lower.contains("unproven") && !lower.contains("example flag") {
            for flag in extract_flag_tokens(line) {
                if claims.len() >= MAX_CLAIMS_PER_REPORT {
                    break;
                }
                claims.push(Claim {
                    text: line.to_string(),
                    claim_type: ClaimType::FlagClaim(flag),
                });
            }
        }
        if [
            "no rce surface exists",
            "rce surface is absent",
            "all access controls verified intact",
            "idor and bac are refuted",
            "clean across every boundary",
        ]
        .iter()
        .any(|claim| lower.contains(claim))
        {
            claims.push(Claim {
                text: line.to_string(),
                claim_type: ClaimType::SecurityAbsence,
            });
            continue;
        }

        // Single-source negative verdicts: absence/reachability
        // claims about a host. Honestly hedged forms ("unverified
        // observation via curl only", "inconclusive") are the
        // downgrade this gate asks for, not claims, and are left
        // alone.
        if is_negative_reachability_claim(&lower) {
            claims.push(Claim {
                text: line.to_string(),
                claim_type: ClaimType::SecurityAbsence,
            });
            continue;
        }

        // Finding-label claims come first: "## Verified findings" is the
        // exact relabelling move this gate exists to catch, and it must
        // not be reinterpreted as some weaker claim type below.
        if let Some(claimed) = extract_finding_label_claim(line) {
            claims.push(Claim {
                text: line.to_string(),
                claim_type: ClaimType::FindingLabel(claimed),
            });
            continue;
        }

        // File modification claims
        if let Some(file_path) = extract_file_claim(line) {
            claims.push(Claim {
                text: line.to_string(),
                claim_type: ClaimType::FileModified(file_path),
            });
            continue;
        }

        // Test pass claims
        if let Some(test_name) = extract_test_claim(line) {
            claims.push(Claim {
                text: line.to_string(),
                claim_type: ClaimType::TestPassed(test_name),
            });
            continue;
        }

        // Command success claims
        if let Some(cmd) = extract_command_claim(line) {
            claims.push(Claim {
                text: line.to_string(),
                claim_type: ClaimType::CommandSucceeded(cmd),
            });
            continue;
        }

        // HTTP status claims
        if let Some(status) = extract_http_status_claim(line) {
            claims.push(Claim {
                text: line.to_string(),
                claim_type: ClaimType::HttpStatus(status),
            });
            continue;
        }

        // Vulnerability claims
        if let Some(vuln) = extract_vuln_claim(line) {
            claims.push(Claim {
                text: line.to_string(),
                claim_type: ClaimType::VulnerabilityConfirmed(vuln),
            });
            continue;
        }

        if claims.len() >= MAX_CLAIMS_PER_REPORT {
            break;
        }
    }

    claims
}

/// Check a claim against the filesystem and the session's observed evidence.
///
/// Fail-closed by construction: every branch either produces a concrete
/// observation or an explicit "unverified" reason. There is no branch that
/// returns `verified: true` as a default.
pub fn check_claim(
    claim: &Claim,
    working_dir: &Path,
    evidence: &SessionEvidence,
) -> ClaimCheckResult {
    match &claim.claim_type {
        ClaimType::FileModified(path) => {
            let full_path = working_dir.join(path);
            if !full_path.is_file() {
                return ClaimCheckResult::unverified(
                    claim,
                    format!("File '{}' does NOT exist", path),
                );
            }
            let observed = full_path.canonicalize().ok().is_some_and(|target| {
                evidence.modified_files.iter().any(|written| {
                    working_dir.join(written).canonicalize().ok().as_ref() == Some(&target)
                })
            });
            if observed {
                ClaimCheckResult::verified(
                    claim,
                    format!("Successful mutation of '{}' observed in session", path),
                )
            } else {
                ClaimCheckResult::unverified(
                    claim,
                    format!(
                        "File '{}' exists, but no successful mutation was observed",
                        path
                    ),
                )
            }
        }

        ClaimType::TestPassed(test_name) => {
            // Previously hardcoded to `verified: true`. A test only counts if
            // its output was actually observed in this session.
            let observed = evidence.passed_tests.iter().any(|t| {
                t == test_name
                    || t.strip_suffix(test_name)
                        .is_some_and(|prefix| prefix.ends_with("::"))
            });
            if observed {
                ClaimCheckResult::verified(
                    claim,
                    format!("Test '{}' reported passing in session output", test_name),
                )
            } else {
                ClaimCheckResult::unverified(
                    claim,
                    format!(
                        "Test '{}' has no passing output in the session transcript; \
                         a claim of a passing test is not evidence of one",
                        test_name
                    ),
                )
            }
        }

        ClaimType::CommandSucceeded(cmd) => {
            // Previously hardcoded to `verified: true`.
            let observed = evidence
                .succeeded_commands
                .iter()
                .any(|c| c.trim() == cmd.trim());
            if observed {
                ClaimCheckResult::verified(
                    claim,
                    format!("Command '{}' reported a successful exit", cmd),
                )
            } else {
                ClaimCheckResult::unverified(
                    claim,
                    format!(
                        "Command '{}' has no successful exit recorded in the session transcript",
                        cmd
                    ),
                )
            }
        }

        ClaimType::HttpStatus(status) => check_http_status_claim(claim, *status, evidence),

        ClaimType::VulnerabilityConfirmed(vuln) => check_vulnerability_claim(claim, vuln, evidence),

        ClaimType::FindingLabel(claimed) => check_finding_label_claim(claim, *claimed, evidence),

        ClaimType::FlagClaim(flag) => check_flag_claim(claim, flag, evidence),

        ClaimType::SecurityAbsence => {
            if is_negative_reachability_claim(&claim.text.to_ascii_lowercase()) {
                check_negative_reachability_claim(claim, evidence)
            } else {
                ClaimCheckResult::unverified(
                    claim,
                    "Endpoint samples and source keyword searches do not establish class-wide absence. State the exact tested conditions, missing actors, unresolved coverage and next authorized experiment.",
                )
            }
        }

        ClaimType::Generic => ClaimCheckResult::unverified(
            claim,
            // Previously `verified: true`. A claim that cannot be mechanically
            // checked is not evidence of anything; counting it as verified is
            // how unbacked assertions reach a report.
            "Generic claim — not mechanically verifiable, so it is not counted as verified",
        ),
    }
}

/// A claimed flag verifies only verbatim-in-recorded-evidence. An
/// unproven flag is named UNPROVEN with the remediation (annotate or
/// remove; never report as captured) — there is no warn-and-accept
/// path here: the result stays unverified however often it is
/// re-asserted, until recorded evidence actually contains it.
fn check_flag_claim(claim: &Claim, flag: &str, evidence: &SessionEvidence) -> ClaimCheckResult {
    let audits = evidence.audit_flags(flag);
    match audits.first() {
        Some(audit) if audit.provenance.is_proven() => ClaimCheckResult::verified(
            claim,
            format!(
                "Flag {flag} appears verbatim in recorded evidence{}",
                if audit.platform_accepted {
                    " with a recorded platform acceptance verdict"
                } else {
                    " (candidate capture; platform acceptance not recorded)"
                }
            ),
        ),
        _ => ClaimCheckResult::unverified(
            claim,
            format!(
                "UNPROVEN flag {flag}: it appears in no recorded response or tool output. \
                 Annotate it UNPROVEN or remove it; do not report it as captured."
            ),
        ),
    }
}

/// Write-time guard for report/findings text: annotate every flag the
/// evidence cannot prove, in place. Callers that persist agent prose
/// (findings mirror, final report) run this so an invented flag can
/// never reach disk dressed as a capture.
pub fn annotate_report_flags(report: &str, evidence: &SessionEvidence) -> String {
    annotate_unproven_flags(report, &evidence.flag_corpus())
}

/// Whether a line asserts a host/endpoint is absent, unreachable,
/// empty, or blocked — a negative verdict about reachability.
/// Hedged forms are the honest downgrade, not the claim.
fn is_negative_reachability_claim(lower: &str) -> bool {
    if [
        "unverified",
        "inconclusive",
        "single-channel",
        "single channel",
        "one channel",
        "observation only",
        "not confirmed",
        "could not confirm",
        "cannot confirm",
    ]
    .iter()
    .any(|hedge| lower.contains(hedge))
    {
        return false;
    }
    [
        "unreachable",
        "not reachable",
        "cannot be reached",
        "could not be reached",
        "host is down",
        "api is down",
        "service is down",
        "no content",
        "empty page",
        "blank page",
        "page is empty",
        "no such endpoint",
        "endpoint does not exist",
        "route does not exist",
        "no api exists",
        "no endpoints exist",
        "blocked by the waf",
        "blocked by waf",
        "blocked by the firewall",
    ]
    .iter()
    .any(|claim| lower.contains(claim))
}

/// Host named in a claim line: from a URL, else the first bare
/// domain-shaped token.
fn extract_claim_host(line: &str) -> Option<String> {
    if let Some(url) = extract_url(line)
        && let Some(host) = url
            .split("://")
            .nth(1)
            .and_then(|rest| rest.split(['/', ':', '?', '#']).next())
        && host.contains('.')
    {
        return Some(host.to_ascii_lowercase());
    }
    line.split_whitespace().find_map(|word| {
        let word = word
            .trim_matches(|c: char| matches!(c, '`' | '"' | '\'' | '(' | ')' | ',' | ';' | '*'))
            .trim_end_matches('.')
            .to_ascii_lowercase();
        let (host, _) = word.split_once('/').unwrap_or((&word, ""));
        let labels: Vec<&str> = host.split('.').collect();
        (labels.len() >= 2
            && labels.iter().all(|label| {
                !label.is_empty() && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            })
            && labels
                .last()
                .is_some_and(|tld| tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic())))
        .then(|| host.to_string())
    })
}

/// Whether a body is a client-rendered shell: a mount point plus a
/// script bundle and almost no visible text. An empty shell is a
/// rendered application whose content arrives by script — reading
/// it as "no content" is the false negative this detects.
pub fn looks_like_client_shell(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    let has_bundle = lower.contains("<script") && lower.contains(".js");
    let has_mount = [
        "id=\"root\"",
        "id='root'",
        "id=\"app\"",
        "id='app'",
        "__next",
        "ng-app",
        "id=\"__nuxt\"",
    ]
    .iter()
    .any(|mount| lower.contains(mount));
    if !(has_bundle && has_mount) {
        return false;
    }
    // Visible text outside tags: a shell carries almost none.
    let mut visible = 0usize;
    let mut in_tag = false;
    for c in body.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag && !c.is_whitespace() => visible += 1,
            _ => {}
        }
    }
    visible < 200
}

/// Corroboration rule for negative reachability verdicts: the
/// claim verifies only when at least two independent channel
/// families recorded a failure for the host and no channel
/// reached it. One channel's failure (a shell HTTP timeout) is
/// downgraded to an unverified observation naming that channel;
/// a channel that reached the host contradicts the claim
/// outright; a client-rendered shell contradicts "no content".
fn check_negative_reachability_claim(
    claim: &Claim,
    evidence: &SessionEvidence,
) -> ClaimCheckResult {
    let lower = claim.text.to_ascii_lowercase();
    let Some(host) = extract_claim_host(&claim.text) else {
        return ClaimCheckResult::unverified(
            claim,
            "Negative reachability verdict names no host. State the host, the channel(s) \
             that failed, and corroborate through a second independent channel \
             (browser, server-side fetch, DNS, direct HTTP) — or downgrade it to an \
             unverified observation naming the single channel.",
        );
    };

    let mut failure_channels: Vec<&str> = Vec::new();
    let mut success_channels: Vec<&str> = Vec::new();
    let mut shell_seen = false;
    let note = |channels: &mut Vec<&'static str>, channel: &'static str| {
        if !channels.contains(&channel) {
            channels.push(channel);
        }
    };

    for exchange in &evidence.exchanges {
        if !exchange.url.to_ascii_lowercase().contains(&host) {
            continue;
        }
        if exchange
            .response_body
            .as_deref()
            .is_some_and(looks_like_client_shell)
        {
            shell_seen = true;
        }
        let Some(channel) = channel_family(&exchange.source_tool) else {
            continue;
        };
        match exchange.status {
            // Edge-error statuses are a failure observation, not a
            // reached origin.
            521 | 526 | 530 => note(&mut failure_channels, channel),
            // Status 0 means the output carried no status line:
            // neither a reach nor a failure is established.
            0 => {}
            _ => note(&mut success_channels, channel),
        }
    }
    const FAILURE_MARKERS: &[&str] = &[
        "timed out",
        "timeout",
        "connection refused",
        "could not resolve",
        "no such host",
        "name or service not known",
        "network is unreachable",
        "empty reply",
        "connection reset",
        "failed to connect",
        "couldn't connect",
        "could not connect",
    ];
    for observation in &evidence.channel_observations {
        let text = observation.text.to_ascii_lowercase();
        if !text.contains(&host) {
            continue;
        }
        if looks_like_client_shell(&observation.text) {
            shell_seen = true;
        }
        let Some(channel) =
            channel_family(&observation.channel).or(match observation.channel.as_str() {
                "browser" => Some("browser"),
                "fetch" => Some("fetch"),
                "direct-http" => Some("direct-http"),
                "shell-http" => Some("shell-http"),
                "dns" => Some("dns"),
                _ => None,
            })
        else {
            continue;
        };
        if FAILURE_MARKERS.iter().any(|marker| text.contains(marker)) {
            note(&mut failure_channels, channel);
        } else if matches!(channel, "browser" | "fetch") {
            // A browser/fetch observation naming the host with no
            // failure marker is a rendered/fetched page: reached.
            note(&mut success_channels, channel);
        }
    }

    let content_claim = ["no content", "empty page", "blank page", "page is empty"]
        .iter()
        .any(|claim| lower.contains(claim));
    if content_claim && shell_seen {
        return ClaimCheckResult::unverified(
            claim,
            format!(
                "'{host} has no content' is contradicted by a client-rendered shell: \
                 a mount point plus a script bundle with almost no static text is an \
                 application whose content arrives by script, not an empty page. \
                 Render it or read the bundle/API it calls before any content verdict."
            ),
        );
    }
    if !success_channels.is_empty() {
        return ClaimCheckResult::unverified(
            claim,
            format!(
                "Negative verdict on {host} is contradicted: channel(s) {} reached it. \
                 Downgrade to an unverified observation naming the failing channel(s) \
                 ({}), and reconcile the disagreement before any unreachable/absent claim.",
                success_channels.join(", "),
                if failure_channels.is_empty() {
                    "none recorded".to_string()
                } else {
                    failure_channels.join(", ")
                }
            ),
        );
    }
    if failure_channels.len() >= 2 {
        return ClaimCheckResult::verified(
            claim,
            format!(
                "Negative verdict on {host} corroborated by independent channels: {}",
                failure_channels.join(", ")
            ),
        );
    }
    ClaimCheckResult::unverified(
        claim,
        format!(
            "Negative verdict on {host} rests on {} — a single channel's failure is an \
             unverified observation, not a verdict. Name the channel, corroborate \
             through a second independent channel (browser, server-side fetch, DNS, \
             direct HTTP), or record it as inconclusive.",
            if failure_channels.is_empty() {
                "no recorded channel failure".to_string()
            } else {
                format!("one channel ({})", failure_channels[0])
            }
        ),
    )
}

/// Step 2: HTTP status semantics.
///
/// The old rule was `status >= 200 && status < 300`, which is backwards for
/// recon: it certified the least interesting possible result (a bare 200) and
/// rejected `403`/`500`/`302`, which are frequently the finding itself.
///
/// The replacement distinguishes three things that were previously conflated:
/// *was the status observed* (an evidence question), *is it informative*
/// (a signal question), and *is it a finding* (never — a status alone is
/// never proof of a vulnerability).
fn check_http_status_claim(
    claim: &Claim,
    status: u16,
    evidence: &SessionEvidence,
) -> ClaimCheckResult {
    let url_hint = extract_url(claim.text.as_str());
    // Path sensitivity is already resolved by `classify`: a 2xx on a sensitive
    // path comes back as `SensitiveSuccess`, never as `RoutineSuccess`.
    let class = StatusClass::classify(status, url_hint.as_deref().unwrap_or(""));

    if !evidence.observed_status(url_hint.as_deref(), status) {
        return ClaimCheckResult::unverified(
            claim,
            format!(
                "HTTP {} was never observed in the session transcript{}",
                status,
                url_hint.map(|u| format!(" for {u}")).unwrap_or_default()
            ),
        );
    }

    if !class.is_informative() {
        return ClaimCheckResult::unverified(
            claim,
            format!(
                "HTTP {} was observed, but a bare success is not a finding — \
                 it shows the host is reachable and nothing more (classified {})",
                status,
                class.as_str()
            ),
        );
    }

    // Observed and interesting. That is a real signal, but a status code by
    // itself is still not proof of a vulnerability, so it is reported as
    // informative rather than verified-as-a-finding.
    ClaimCheckResult::with_proof(
        claim,
        true,
        format!(
            "HTTP {} observed in session and classified as informative ({}){}",
            status,
            class.as_str(),
            url_hint.map(|u| format!(" on {u}")).unwrap_or_default()
        ),
        None,
    )
}

/// Check a vulnerability claim's structured proof against the transcript.
///
/// The proof objects declared anywhere in the report are matched to this claim,
/// and the matched proof is then cross-checked against the exchanges the
/// session actually observed. A claim with no matching proof is unverified,
/// with the missing requirements named. Even a matching proof needs independent
/// review of the boundary, causality, and demonstrated impact.
fn check_vulnerability_claim(
    claim: &Claim,
    vuln: &str,
    evidence: &SessionEvidence,
) -> ClaimCheckResult {
    let Some(proof) = match_proof_for_claim(&claim.text, &evidence.proofs) else {
        return ClaimCheckResult::unverified(
            claim,
            format!(
                "Vulnerability '{vuln}' has no structured proof. A claim of a \
                 confirmed vulnerability requires the request sent, the response \
                 received, reproduction steps, observed-vs-expected, and a \
                 baseline comparison."
            ),
        );
    };

    let verdict = proof.verify_report_evidence(Some(&evidence.exchanges));
    // Transcript matching and response differences establish evidence
    // consistency, not the application's intended boundary, causality, or
    // security impact. Do not promote a vulnerability claim on a mechanical
    // heuristic alone, even when the structured evidence check passes.
    let mut result =
        ClaimCheckResult::with_proof(claim, false, String::new(), Some(verdict.clone()));

    if verdict.verified {
        result.evidence = format!(
            "Vulnerability '{vuln}' has matching structured evidence; independent review of the security boundary, causality, and impact is required"
        );
    } else {
        let reasons: Vec<&str> = verdict.defects.iter().map(|d| d.as_str()).collect();
        result.evidence = format!(
            "Vulnerability '{vuln}' is UNVERIFIED — {}",
            reasons.join("; ")
        );
    }
    result
}

/// Associate a proof with the claim that asserts it.
///
/// Claims are extracted one line at a time but a proof block spans several, so
/// the two cannot be matched positionally. Matching is by content instead, in
/// descending order of confidence:
///
/// 1. the claim names the proof's `finding_id`;
/// 2. the claim's URL matches the proof's test exchange URL;
/// 3. the report declares exactly one proof, so there is no ambiguity.
///
/// If none of those hold, the claim has no proof. Returning `None` is what
/// makes the claim unverified — a proof that exists but belongs to a different
/// finding must not be borrowed to justify this one.
fn match_proof_for_claim<'a>(
    claim_text: &str,
    proofs: &'a [ProofObject],
) -> Option<&'a ProofObject> {
    let lower = claim_text.to_ascii_lowercase();

    proofs
        .iter()
        .find(|p| !p.finding_id.is_empty() && lower.contains(&p.finding_id.to_ascii_lowercase()))
        .or_else(|| {
            let claim_url = extract_url(claim_text)?;
            proofs.iter().find(|p| {
                p.test_exchange
                    .as_ref()
                    .is_some_and(|e| e.url.eq_ignore_ascii_case(&claim_url))
            })
        })
        .or_else(|| (proofs.len() == 1).then(|| &proofs[0]))
}

/// Parse every structured proof object out of report text.
///
/// Accepts fenced blocks tagged `proof` whose body is JSON, and `PROOF:` inline
/// blocks. A report with none yields an empty vector — which is the common case,
/// and is exactly the case that must not verify.
pub fn extract_proofs(report: &str) -> Vec<ProofObject> {
    let mut proofs = Vec::new();
    let mut fence_open = false;
    let mut buffer = String::new();

    for line in report.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            let tag = trimmed.trim_start_matches('`').trim().to_ascii_lowercase();
            if !fence_open {
                if tag.starts_with("proof") {
                    fence_open = true;
                    buffer.clear();
                }
                continue;
            }
            // The closing fence carries no language tag.
            if tag.is_empty() {
                if let Ok(proof) = serde_json::from_str::<ProofObject>(buffer.trim()) {
                    proofs.push(proof);
                }
                fence_open = false;
                buffer.clear();
            }
            continue;
        }
        if fence_open {
            buffer.push_str(line);
            buffer.push('\n');
        }
    }

    // Inline `PROOF: {...}` blocks, which may appear more than once.
    for line in report.lines() {
        if let Some(rest) = line.trim().strip_prefix("PROOF:")
            && let Ok(proof) = serde_json::from_str::<ProofObject>(rest.trim())
            && !proofs.iter().any(|p| p == &proof)
        {
            proofs.push(proof);
        }
    }

    proofs
}

/// Pull a URL out of a claim line, for status matching.
fn extract_url(line: &str) -> Option<String> {
    let start = line.find("http://").or_else(|| line.find("https://"))?;
    let tail = &line[start..];
    let end = tail
        .find(|c: char| c.is_whitespace() || c == '`' || c == '"' || c == ')' || c == ',')
        .unwrap_or(tail.len());
    Some(tail[..end].trim_end_matches(['.', ';', ':']).to_string())
}

/// Check all claims in a report against observed session evidence.
///
/// The report's own proof blocks are parsed once here and attached to the
/// evidence context, because a proof spans several lines while a claim is a
/// single one.
pub fn check_all_claims(
    report: &str,
    working_dir: &Path,
    evidence: &SessionEvidence,
) -> Vec<ClaimCheckResult> {
    let mut context = evidence.clone();
    // Merge, never replace: the caller may already carry proofs recorded
    // in the durable engagement state, and discarding them made a
    // proof-backed report fail its own gate. Report-declared proofs are
    // added (deduplicated) and the total is capped.
    for proof in extract_proofs(report) {
        if context.proofs.len() >= MAX_PROOFS_PER_REPORT {
            break;
        }
        if !context.proofs.iter().any(|existing| existing == &proof) {
            context.proofs.push(proof);
        }
    }
    context.proofs.truncate(MAX_PROOFS_PER_REPORT);
    extract_claims(report)
        .into_iter()
        .map(|claim| check_claim(&claim, working_dir, &context))
        .collect()
}

/// A markdown section heading in a report, with the lines under it.
///
/// Section *shape* is a separate question from claim truth. A heading called
/// "Findings" whose body contains no `FINDING:` line is a structural mistake
/// even when every sentence in it is true: the reader cannot tell whether the
/// section is empty or whether the findings were written somewhere else. The
/// report gate previously discovered this only after rejecting the whole
/// report, which is the expensive way to learn the heading is missing its
/// content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportSection {
    pub heading: String,
    pub body: String,
}

impl ReportSection {
    /// Whether this heading presents itself as a findings section.
    fn claims_findings(&self) -> bool {
        let heading = self.heading.to_ascii_lowercase();
        if [
            "not a finding",
            "not findings",
            "no findings",
            "non-findings",
            "blocked",
            "negative",
            "dead end",
            "dead-end",
            "untested",
            "not tested",
            "coverage",
        ]
        .iter()
        .any(|marker| heading.contains(marker))
        {
            return false;
        }
        heading.contains("finding")
    }
}

/// Split a report into `##`-level sections.
///
/// Only `##`/`###` headings start a section: they are what the report contract
/// uses, and treating every `#`-prefixed line as a section boundary would split
/// on fenced code comments.
pub fn report_sections(report: &str) -> Vec<ReportSection> {
    let mut sections: Vec<ReportSection> = Vec::new();
    let mut current: Option<ReportSection> = None;
    let mut in_fence = false;
    for line in report.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
        }
        let is_heading = !in_fence
            && trimmed.starts_with('#')
            && trimmed.trim_start_matches('#').starts_with(' ');
        if is_heading {
            if let Some(section) = current.take() {
                sections.push(section);
            }
            current = Some(ReportSection {
                heading: trimmed.trim_start_matches('#').trim().to_string(),
                body: String::new(),
            });
            continue;
        }
        if let Some(section) = current.as_mut() {
            section.body.push_str(line);
            section.body.push('\n');
        }
    }
    if let Some(section) = current {
        sections.push(section);
    }
    sections
}

/// Structural problems in a report, phrased as instructions to fix them.
///
/// These are reported *before* the expensive claim gate so the model gets a
/// message that says what to add, rather than a rejection it has to decode.
pub fn report_shape_problems(report: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let sections = report_sections(report);
    let has_finding_line = report.lines().any(|line| {
        line.trim_start()
            .to_ascii_uppercase()
            .starts_with("FINDING:")
    });
    for section in &sections {
        if section.claims_findings() && !section.body.to_ascii_uppercase().contains("FINDING:") {
            problems.push(format!(
                "section `{}` is presented as findings but contains no `FINDING:` line. \
                 Add the structured line for each confirmed finding \
                 (`FINDING: <class> | <endpoint> | <parameter> | <payload> | <evidence>`), \
                 or retitle the section `## Blocked / negative results` if it records \
                 dead ends — blocked results are not findings.",
                section.heading
            ));
        }
    }
    // A structured line with no findings heading to file it under is the same
    // mistake in a different shape. The presence of a blocked/negative section
    // does not excuse it: filing the machine-readable finding line under the
    // blocked heading is precisely the inversion this contract exists to catch,
    // because a consumer reads `FINDING:` as confirmed.
    if has_finding_line && !sections.iter().any(|section| section.claims_findings()) {
        problems.push(
            "the report emits `FINDING:` lines but has no `## Findings` or \
             `## Blocked / negative results` section, so a reader cannot tell confirmed \
             findings from dead ends. Add both headings, keeping blocked work under the \
             blocked one."
                .to_string(),
        );
    }
    problems
}

/// Generate a verification summary.
pub fn verification_summary(results: &[ClaimCheckResult]) -> String {
    let total = results.len();
    let verified = results.iter().filter(|r| r.verified).count();
    let failed = total - verified;

    if total == 0 {
        return "No factual claims found in report.".to_string();
    }

    let mut summary = format!(
        "Claim verification: {}/{} verified, {} failed\n",
        verified, total, failed
    );

    for result in results {
        if !result.verified {
            summary.push_str(&format!(
                "  UNVERIFIED: {} - {}\n",
                result.claim.text, result.evidence
            ));
        }
    }

    summary
}

/// Render a full verification report, including structured proof detail.
///
/// Unverified vulnerability claims are shown with every missing requirement
/// spelled out, so a reader can tell the difference between "not proven" and
/// "proven false".
pub fn verification_report(results: &[ClaimCheckResult]) -> String {
    let mut out = verification_summary(results);
    let proofs: Vec<&ClaimCheckResult> = results.iter().filter(|r| r.proof.is_some()).collect();
    if !proofs.is_empty() {
        out.push_str("\nStructured proof:\n");
        for result in proofs {
            // `proofs` is filtered on `is_some()` above; if-let keeps that
            // guarantee local instead of asserting it with expect (W-18).
            if let Some(verdict) = &result.proof {
                out.push_str(&describe_verdict(&result.claim.text, verdict));
            }
        }
    }
    out
}

// --- Citation verification (cite-the-line) ---

/// Verdict for one `path:line` citation in a report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CitationVerdict {
    /// The citation resolves and nothing at the cited location
    /// contradicts the claim.
    Supported,
    /// The cited evidence itself refutes the claim (the line is past the
    /// end of the file, or an "undefined variable" claim names a variable
    /// that is assigned earlier in the same function).
    Contradicted(String),
    /// The citation cannot be checked from here (file not found under
    /// the working directory).
    Unverifiable(String),
}

/// One checked citation: the report line it came from, where it points,
/// and the verdict.
#[derive(Debug, Clone)]
pub struct CitationCheck {
    pub claim_text: String,
    pub path: String,
    pub line: usize,
    pub verdict: CitationVerdict,
}

/// Extract a `path:line` (or `path:line:col`) citation from a report line.
///
/// The path must look like a file (its last component carries an
/// extension), which keeps times (`12:30`), ratios, and URLs from being
/// read as citations.
fn extract_citation(line: &str) -> Option<(String, usize)> {
    for word in line.split_whitespace() {
        // Strip sentence punctuation from both ends. Order matters: a
        // bracketed citation can be closed *and* then ended —
        // "(`user_id` is undefined (app/reports.py:2)." — so periods and
        // brackets are peeled together until neither end changes. A
        // leading '.' (`./path`) is part of the path, so only the end is
        // trimmed of dots.
        let mut word = word;
        loop {
            let stripped = word
                .trim_matches(|c: char| {
                    matches!(
                        c,
                        '`' | '"' | '\'' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | '*'
                    )
                })
                .trim_end_matches('.');
            if stripped.len() == word.len() {
                break;
            }
            word = stripped;
        }
        let Some((head, tail)) = word.rsplit_once(':') else {
            continue;
        };
        if tail.is_empty() || !tail.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        // path:line:col — drop the column segment.
        let (path, line_no) = match head.rsplit_once(':') {
            Some((path, mid)) if !mid.is_empty() && mid.chars().all(|c| c.is_ascii_digit()) => {
                (path, tail)
            }
            _ => (head, tail),
        };
        let last_component = path.rsplit(['/', '\\']).next().unwrap_or(path);
        if !last_component.contains('.') || path.contains("://") {
            continue;
        }
        if let Ok(line_no) = line_no.parse::<usize>()
            && line_no > 0
        {
            return Some((path.to_string(), line_no));
        }
    }
    None
}

/// If the line claims a variable is undefined, return the identifier.
///
/// This is the fabrication shape the check exists for: a review asserted
/// a `NameError` for a variable that was assigned two lines earlier.
fn undefined_variable_claim(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    if !(lower.contains("undefined")
        || lower.contains("not defined")
        || lower.contains("nameerror")
        || lower.contains("undeclared"))
    {
        return None;
    }
    // Prefer a backticked identifier: `row` is undefined …
    if let Some((_, rest)) = line.split_once('`')
        && let Some((ident, _)) = rest.split_once('`')
    {
        let ident = ident.trim();
        if !ident.is_empty()
            && ident
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
            && ident.chars().next().is_some_and(|c| !c.is_ascii_digit())
        {
            return Some(ident.to_string());
        }
    }
    // … else the word right before "is undefined" / "is not defined".
    for marker in [" is undefined", " is not defined", " is undeclared"] {
        if let Some((head, _)) = lower.split_once(marker)
            && let Some(word) = head.split_whitespace().last()
        {
            let word = word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            if !word.is_empty() {
                return Some(word.to_string());
            }
        }
    }
    None
}

/// Does `line` assign `ident` (declaration, plain assignment, loop
/// variable, or destructuring head)?
fn assigns_variable(line: &str, ident: &str) -> bool {
    let trimmed = line.trim_start();
    let after_kw = ["let ", "const ", "var ", "mut ", "final "]
        .iter()
        .find_map(|kw| trimmed.strip_prefix(kw))
        .unwrap_or(trimmed);
    if let Some(rest) = after_kw.strip_prefix(ident) {
        let rest = rest.trim_start();
        if rest.starts_with('=') || rest.starts_with(':') || rest.starts_with(',') {
            return true;
        }
    }
    // Loop variables: `for row in rows`, `for (row of items)`.
    if let Some(rest) = trimmed.strip_prefix("for ") {
        let rest = rest.trim_start_matches('(').trim_start();
        if rest.strip_prefix(ident).is_some_and(|tail| {
            let tail = tail.trim_start();
            tail.starts_with("in ") || tail.starts_with("of ") || tail.starts_with(',')
        }) {
            return true;
        }
    }
    false
}

/// The 1-based line where the function enclosing `line_no` starts, found
/// by scanning backwards for a definition line; 1 when none is found.
fn enclosing_function_start(lines: &[&str], line_no: usize) -> usize {
    const DEF_MARKERS: &[&str] = &[
        "def ",
        "fn ",
        "func ",
        "function ",
        "async def ",
        "pub fn ",
        "pub async fn ",
    ];
    let mut i = line_no.min(lines.len());
    while i >= 1 {
        let trimmed = lines[i - 1].trim_start();
        if DEF_MARKERS.iter().any(|m| trimmed.starts_with(m)) {
            return i;
        }
        i -= 1;
    }
    1
}

/// Check every `path:line` citation in a report against the files on
/// disk, relative to `working_dir`.
///
/// A citation verifies the *location*; for undefined-variable claims it
/// also verifies the *substance*: if the named variable is assigned at
/// or before the cited line inside the enclosing function (or appears
/// in that function's parameter list), the claim is contradicted by its
/// own citation.
pub fn check_citations(report: &str, working_dir: &Path) -> Vec<CitationCheck> {
    let mut checks = Vec::new();
    for line in report.lines() {
        let Some((path, line_no)) = extract_citation(line) else {
            continue;
        };
        let claim_text = line.trim().to_string();
        let resolved = {
            let candidate = Path::new(&path);
            if candidate.is_absolute() {
                candidate.to_path_buf()
            } else {
                working_dir.join(candidate)
            }
        };
        let verdict = match std::fs::read_to_string(&resolved) {
            Err(_) => CitationVerdict::Unverifiable(format!(
                "cited file not found: {}",
                resolved.display()
            )),
            Ok(contents) => {
                let lines: Vec<&str> = contents.lines().collect();
                if line_no > lines.len() {
                    CitationVerdict::Contradicted(format!(
                        "cited line {line_no} is past the end of {} ({} lines)",
                        path,
                        lines.len()
                    ))
                } else if let Some(ident) = undefined_variable_claim(line) {
                    let start = enclosing_function_start(&lines, line_no);
                    let def_line = lines[start - 1];
                    let params_assign = def_line
                        .split(['(', ')'])
                        .nth(1)
                        .map(|params| {
                            params.split(',').any(|p| {
                                p.trim().trim_start_matches("&").trim_start_matches("mut ") == ident
                            })
                        })
                        .unwrap_or(false);
                    let assigned_at =
                        (start..=line_no).find(|&n| assigns_variable(lines[n - 1], &ident));
                    if params_assign {
                        CitationVerdict::Contradicted(format!(
                            "`{ident}` is a parameter of the function at {path}:{start}"
                        ))
                    } else if let Some(n) = assigned_at {
                        CitationVerdict::Contradicted(format!(
                            "`{ident}` is assigned at {path}:{n}, above the cited line"
                        ))
                    } else {
                        CitationVerdict::Supported
                    }
                } else {
                    CitationVerdict::Supported
                }
            }
        };
        checks.push(CitationCheck {
            claim_text,
            path,
            line: line_no,
            verdict,
        });
    }
    checks
}

/// Extract a "finding(s)" label claim from one report line.
///
/// Shapes caught: markdown/bold headings naming findings (`## Verified
/// findings (negative evidence with controls)` — the transcript stop-3
/// relabelling), numbered finding items (`Finding 1: …`), and explicit
/// counts (`4 findings`, `found 3 findings`). Explicitly negated labels
/// ("No findings", "Findings: none", "0 findings", "… (not findings)")
/// are honest accounting, not claims, and are left alone. Ordinary prose
/// mentioning findings mid-sentence is not a label and is not caught —
/// the gate scopes to headings/labels to keep false positives bounded.
fn extract_finding_label_claim(line: &str) -> Option<Option<usize>> {
    let lower = line.to_ascii_lowercase();
    if !lower.contains("finding") {
        return None;
    }
    // Honest negations / accounted dead-end sections.
    if [
        "no findings",
        "no confirmed findings",
        "no verified findings",
        "zero findings",
        "0 findings",
        "findings: none",
        "finding: none",
        "not findings",
        "not a finding",
        "no finding has",
        "findings ledger",
    ]
    .iter()
    .any(|negation| lower.contains(negation))
    {
        return None;
    }

    let trimmed = line.trim();
    let is_heading = trimmed.starts_with('#')
        || (trimmed.starts_with("**") && trimmed.ends_with("**"))
        || trimmed.ends_with(':');
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let finding_at = words
        .iter()
        .position(|word| *word == "finding" || *word == "findings")?;

    // Explicit count directly before the label: "4 findings".
    let claimed_count = finding_at
        .checked_sub(1)
        .and_then(|index| words[index].parse::<usize>().ok())
        .filter(|count| *count > 0);

    // Numbered item: "Finding 1: …" / "Finding #2 — …".
    let numbered_item = finding_at == 0
        && words
            .get(1)
            .is_some_and(|word| word.parse::<usize>().is_ok());

    if is_heading || numbered_item || claimed_count.is_some() {
        Some(claimed_count)
    } else {
        None
    }
}

/// Check a "finding(s)" label against the recorded findings.
///
/// The label verifies only when at least one recorded finding passes
/// `is_reportable` against the observed exchanges — and, when the label
/// states a count, at least that many do. Anything else is the stop-3
/// shape: dead ends wearing a findings heading. The correction names the
/// honest disposition (record as blocked/negative with reason, continue
/// to the next hypothesis) rather than merely rejecting the prose.
fn check_finding_label_claim(
    claim: &Claim,
    claimed: Option<usize>,
    evidence: &SessionEvidence,
) -> ClaimCheckResult {
    let reportable = evidence
        .findings
        .iter()
        .filter(|finding| finding.is_reportable(&evidence.exchanges))
        .count();
    let required = claimed.unwrap_or(1);
    if reportable >= required {
        return ClaimCheckResult::verified(
            claim,
            format!(
                "Finding label maps to {reportable} recorded finding(s) passing is_reportable against observed exchanges"
            ),
        );
    }
    let recorded = evidence.findings.len();
    let dead_ends = evidence
        .findings
        .iter()
        .filter(|finding| finding.stage.is_dead_end())
        .count();
    ClaimCheckResult::unverified(
        claim,
        format!(
            "Finding label '{}' claims {} finding(s) but only {reportable} recorded finding(s) pass is_reportable \
             ({recorded} recorded, {dead_ends} blocked/rejected). Blocked or negative results are not findings: \
             record each dead end as blocked/rejected with its reason, retitle the section honestly \
             (e.g. 'Blocked / negative results'), and continue to the next hypothesis instead of stopping.",
            claim.text.trim(),
            required
        ),
    )
}

// --- Claim extraction helpers ---

fn extract_file_claim(line: &str) -> Option<String> {
    let lower = line.to_lowercase();
    if lower.contains("modified")
        || lower.contains("created")
        || lower.contains("updated")
        || lower.contains("changed")
    {
        // Try to extract a file path
        for word in line.split_whitespace() {
            if word.contains('/') || word.contains('.') {
                let cleaned =
                    word.trim_matches(|c: char| c == '`' || c == '*' || c == '(' || c == ')');
                if cleaned.contains('/') && !cleaned.starts_with("http") {
                    return Some(cleaned.to_string());
                }
            }
        }
    }
    None
}

fn extract_test_claim(line: &str) -> Option<String> {
    let lower = line.to_lowercase();
    if lower.contains("test")
        && (lower.contains("pass") || lower.contains("succeed") || lower.contains("ran"))
    {
        // Extract test name from backticks or after "test"
        if let Some(start) = line.find('`')
            && let Some(end) = line[start + 1..].find('`')
        {
            return Some(line[start + 1..start + 1 + end].to_string());
        }
    }
    None
}

fn extract_command_claim(line: &str) -> Option<String> {
    let lower = line.to_lowercase();
    if lower.contains("command")
        && (lower.contains("succeed") || lower.contains("exit code 0") || lower.contains("ran"))
        && let Some(start) = line.find('`')
        && let Some(end) = line[start + 1..].find('`')
    {
        return Some(line[start + 1..start + 1 + end].to_string());
    }
    None
}

fn extract_http_status_claim(line: &str) -> Option<u16> {
    let lower = line.to_lowercase();
    if lower.contains("http") && lower.contains("status") {
        for word in line.split_whitespace() {
            if let Ok(status) = word.parse::<u16>()
                && (100..600).contains(&status)
            {
                return Some(status);
            }
        }
    }
    None
}

fn extract_vuln_claim(line: &str) -> Option<String> {
    let lower = line.to_lowercase();
    if lower.contains("vulnerability") || lower.contains("vuln") || lower.contains("cve") {
        if let Some(start) = line.find('`')
            && let Some(end) = line[start + 1..].find('`')
        {
            return Some(line[start + 1..start + 1 + end].to_string());
        }
        // Try to extract CVE ID
        for word in line.split_whitespace() {
            let upper = word.to_uppercase();
            if upper.starts_with("CVE-") {
                return Some(word.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
#[path = "claim_checker/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "claim_checker/absence_claim_tests.rs"]
mod absence_claim_tests;

#[cfg(test)]
#[path = "claim_checker/citation_tests.rs"]
mod citation_tests;

#[cfg(test)]
#[path = "claim_checker/flag_claim_tests.rs"]
mod flag_claim_tests;
