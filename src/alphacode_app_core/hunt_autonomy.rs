//! Hunt autonomy: scope installation from the operator's own
//! instruction, published-program-scope intersection, and the
//! program rotation queue.
//!
//! The defect this module removes: the user's instruction ("hunt
//! app.example.com", "hunt the HackerOne program X") was parsed for
//! leads but deliberately not for scope, so the only install channel
//! was an out-of-band token ceremony and the hunt stopped PARTIAL
//! asking the operator to run commands. The user's instruction *is*
//! the authorization; this module captures it at the runtime layer.
//!
//! Boundaries kept, by construction:
//! * Only genuine user text reaches the parser (the caller passes
//!   `latest_task_text`, which excludes tool results, synthetic
//!   pokes, and system reminders). Tool/target content is never
//!   parsed for scope, and swarm workers never call this — they
//!   inherit, so model-authored worker text cannot mint scope.
//! * Fail-narrow: a named URL/bare host installs an exact-host rule
//!   (`=host`), never a bare domain. Wildcards and subdomain-covering
//!   domains install only when written. Quoted, hypothetical,
//!   negated, and question targets install nothing.
//! * A pre-existing operator grant (env/CLI/token/restored) is never
//!   overwritten or widened. An instruction grant may be extended by
//!   a later genuine instruction naming another exact target, and
//!   narrowed by revocation/exclusion phrasing.
//! * Published program scope (local `program.json`/structured file
//!   or a cached snapshot) intersects: installed = user-named ∩
//!   published-in − published-out − user exclusions. A corrupt
//!   program file refuses loudly; exclusions are never dropped.
//! * Provenance + expiry ride in the grant source and a sidecar
//!   record; expired instruction grants are not restored and are
//!   renewed only by a fresh genuine instruction.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::alphacode_security_core::scope_gate::ScopePattern;
use crate::tool::scope::{ScopeGrant, policy_from_lists_checked};

/// Instruction grants live 12 hours; renewal needs a fresh genuine
/// instruction, never a resume/poke.
pub const INSTRUCTION_GRANT_TTL_SECS: i64 = 12 * 3600;
pub const DEFAULT_RATE_RPS: u32 = 5;
pub const DEFAULT_CONCURRENCY: u32 = 4;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramRef {
    pub platform: String,
    pub handle: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedInstruction {
    /// Exact-host / as-written rules the user named.
    pub in_scope: Vec<String>,
    pub exclusions: Vec<String>,
    pub rate_rps: Option<u32>,
    pub concurrency: Option<u32>,
    pub program: Option<ProgramRef>,
    /// Revocation/narrowing phrasing was present.
    pub revocation: bool,
}

impl ParsedInstruction {
    pub fn has_target(&self) -> bool {
        !self.in_scope.is_empty() || self.program.is_some()
    }
}

fn sha256_hex(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn instruction_hash(text: &str) -> String {
    sha256_hex(text.trim())
}

const FILE_EXTENSIONS: &[&str] = &[
    "rs", "md", "json", "toml", "txt", "py", "js", "ts", "tsx", "lock", "yml", "yaml", "sh",
    "html", "css", "png", "jpg", "svg", "pdf", "zip",
];

fn valid_hostname(host: &str) -> bool {
    if host.len() > 253 || !host.contains('.') {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let tld = labels[labels.len() - 1];
    if tld.len() < 2 || !tld.chars().all(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    if FILE_EXTENSIONS.contains(&tld) {
        return false;
    }
    labels.iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

fn push_unique(list: &mut Vec<String>, rule: String) {
    if !list.iter().any(|existing| existing == &rule) {
        list.push(rule);
    }
}

/// Remove quoted spans: a target inside quotes is being discussed,
/// not authorized. Fail-narrow beats guessing.
fn strip_quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut quote: Option<char> = None;
    for ch in text.chars() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                }
                out.push(' ');
            }
            None => {
                if matches!(ch, '"' | '\'' | '`') {
                    quote = Some(ch);
                    out.push(' ');
                } else {
                    out.push(ch);
                }
            }
        }
    }
    out
}

const HYPOTHETICAL_MARKERS: &[&str] = &[
    "hypothetically",
    "for example",
    "e.g.",
    "suppose",
    "what if",
    "if i were",
    "imagine",
    "example target",
    "sample target",
];

const EXCLUSION_MARKERS: &[&str] = &[
    "exclude",
    "excluding",
    "out of scope",
    "out-of-scope",
    "do not test",
    "don't test",
    "never test",
    "not test",
    "remove",
    "revoke",
    "stop hunting",
    "no longer test",
];

fn sentence_is_hypothetical(sentence_lower: &str) -> bool {
    HYPOTHETICAL_MARKERS
        .iter()
        .any(|marker| sentence_lower.contains(marker))
        || sentence_lower.trim_end().ends_with('?')
}

/// Platform hosts whose URL path names a program, not a target host.
fn program_platform(host: &str) -> Option<&'static str> {
    match host {
        "hackerone.com" | "www.hackerone.com" => Some("hackerone"),
        "bugcrowd.com" | "www.bugcrowd.com" => Some("bugcrowd"),
        "yeswehack.com" | "www.yeswehack.com" => Some("yeswehack"),
        "intigriti.com" | "www.intigriti.com" => Some("intigriti"),
        _ => None,
    }
}

fn clean_token(token: &str) -> &str {
    token
        .trim_matches(|c| matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';' | ':'))
        .trim_end_matches('.')
}

/// Parse a genuine user instruction into fail-narrow scope rules.
///
/// Deterministic and conservative: anything ambiguous installs
/// nothing. The caller gates on explicit engagement signal, so a
/// coding turn mentioning a URL never reaches here.
pub fn parse_operator_instruction(text: &str) -> ParsedInstruction {
    let mut parsed = ParsedInstruction::default();
    let unquoted = strip_quoted(text);
    let lower = unquoted.to_ascii_lowercase();
    if lower.contains("revoke")
        || lower.contains("exclude")
        || lower.contains("out of scope")
        || lower.contains("out-of-scope")
        || (lower.contains("remove") && lower.contains("from scope"))
    {
        parsed.revocation = true;
    }
    // Pacing, when stated.
    parsed.rate_rps = parse_pacing(
        &lower,
        &[" rate ", "rate:", "rps", "req/s", "requests per second"],
    );
    parsed.concurrency = parse_pacing(&lower, &["concurrency", " concurrent"]);

    // Program by name: "hackerone program <handle>", "bugcrowd program X".
    for platform in ["hackerone", "bugcrowd", "yeswehack", "intigriti"] {
        if let Some(pos) = lower.find(&format!("{platform} program")) {
            let rest = &unquoted[pos + platform.len() + " program".len()..];
            if let Some(handle) = rest
                .split_whitespace()
                .map(clean_token)
                .find(|token| !token.is_empty())
            {
                let handle = handle
                    .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
                    .to_ascii_lowercase();
                if !handle.is_empty() && !["the", "a", "an", "for", "on"].contains(&handle.as_str())
                {
                    parsed.program = Some(ProgramRef {
                        platform: platform.to_string(),
                        handle,
                    });
                }
            }
        }
    }

    // Sentence-scoped target scan. Sentences split on newlines and
    // ". " so hostnames keep their dots.
    for sentence in unquoted.split(['\n', ';']) {
        for sentence in sentence.split(". ") {
            let sentence_lower = sentence.to_ascii_lowercase();
            if sentence_is_hypothetical(&sentence_lower) {
                continue;
            }
            let mut offset = 0usize;
            for raw_token in sentence.split_whitespace() {
                let token_start = sentence[offset..]
                    .find(raw_token)
                    .map(|pos| offset + pos)
                    .unwrap_or(offset);
                offset = token_start + raw_token.len();
                let token = clean_token(raw_token);
                if token.is_empty() {
                    continue;
                }
                let before = &sentence_lower[..token_start.min(sentence_lower.len())];
                let excluded = EXCLUSION_MARKERS.iter().any(|marker| {
                    before
                        .rsplit(marker)
                        .next()
                        .is_some_and(|tail| tail.split_whitespace().count() <= 4)
                        && before.contains(marker)
                });
                let subdomain_covering = before.contains("subdomains of")
                    || before.contains("all subdomains")
                    || before.contains("including subdomains");
                classify_token(token, excluded, subdomain_covering, &mut parsed);
            }
        }
    }
    // An excluded rule never also installs.
    parsed
        .in_scope
        .retain(|rule| !parsed.exclusions.contains(rule));
    parsed
}

fn parse_pacing(lower: &str, markers: &[&str]) -> Option<u32> {
    for marker in markers {
        if let Some(pos) = lower.find(marker) {
            // Number after the marker ("rate 5") or before it ("5 rps").
            let after = &lower[pos + marker.len()..];
            if let Some(value) = after
                .split(|c: char| !c.is_ascii_digit())
                .find(|part| !part.is_empty())
                .and_then(|part| part.parse::<u32>().ok())
                .filter(|value| (1..=1000).contains(value))
            {
                return Some(value);
            }
            let before = &lower[..pos];
            if let Some(value) = before
                .rsplit(|c: char| !c.is_ascii_digit())
                .find(|part| !part.is_empty())
                .and_then(|part| part.parse::<u32>().ok())
                .filter(|value| (1..=1000).contains(value))
            {
                return Some(value);
            }
        }
    }
    None
}

fn classify_token(
    token: &str,
    excluded: bool,
    subdomain_covering: bool,
    parsed: &mut ParsedInstruction,
) {
    let lower = token.to_ascii_lowercase();
    let emit = |rule: String, parsed: &mut ParsedInstruction| {
        if excluded {
            push_unique(&mut parsed.exclusions, rule);
        } else {
            push_unique(&mut parsed.in_scope, rule);
        }
    };
    // URL: exact host, or a program reference on a platform host.
    if lower.starts_with("http://") || lower.starts_with("https://") {
        if let Ok(url) = url::Url::parse(token)
            && let Some(host) = url.host_str()
        {
            let host = host.to_ascii_lowercase();
            if let Some(platform) = program_platform(&host) {
                let handle = url
                    .path_segments()
                    .and_then(|mut segments| segments.find(|s| !s.is_empty()))
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if !handle.is_empty()
                    && !["opportunities", "programs", "directory"].contains(&handle.as_str())
                {
                    parsed.program = Some(ProgramRef {
                        platform: platform.to_string(),
                        handle,
                    });
                }
                return;
            }
            if subdomain_covering {
                emit(host, parsed);
            } else {
                emit(format!("={host}"), parsed);
            }
        }
        return;
    }
    // Wildcard as written.
    if let Some(suffix) = lower.strip_prefix("*.") {
        if valid_hostname(suffix) {
            emit(format!("*.{suffix}"), parsed);
        }
        return;
    }
    // Exact-host as written.
    if let Some(host) = lower
        .strip_prefix('=')
        .or_else(|| lower.strip_prefix("host:"))
    {
        if valid_hostname(host) || host.parse::<std::net::IpAddr>().is_ok() {
            emit(format!("={host}"), parsed);
        }
        return;
    }
    // IPv4 CIDR / IP as written.
    if lower.contains('/') {
        if crate::alphacode_security_core::scope_gate::parse_ipv4_cidr(&lower).is_some() {
            emit(lower.clone(), parsed);
        }
        return;
    }
    if lower.parse::<std::net::IpAddr>().is_ok() {
        emit(format!("={lower}"), parsed);
        return;
    }
    // Bare host: exact-host only, unless subdomain coverage was
    // explicitly worded.
    let host = lower.trim_end_matches('.');
    if valid_hostname(host) {
        if program_platform(host).is_some() {
            return; // platform host alone names no program and no target
        }
        if subdomain_covering {
            emit(host.to_string(), parsed);
        } else {
            emit(format!("={host}"), parsed);
        }
    }
}

// ---------------------------------------------------------------------------
// Published program scope
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PublishedScope {
    pub program: Option<ProgramRef>,
    pub in_scope: Vec<String>,
    pub out_of_scope: Vec<String>,
    pub excluded_vuln_classes: Vec<String>,
    pub rate_rps: Option<u32>,
    pub concurrency: Option<u32>,
    /// Hash of the source document, for provenance.
    pub snapshot_hash: String,
}

fn rule_from_asset_identifier(identifier: &str) -> Option<String> {
    let identifier = identifier.trim();
    if identifier.is_empty() {
        return None;
    }
    let lower = identifier.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let url = url::Url::parse(identifier).ok()?;
        let host = url.host_str()?.to_ascii_lowercase();
        // A path-scoped asset stays a URL prefix; a bare origin is
        // the exact host.
        if url.path() == "/" || url.path().is_empty() {
            return Some(format!("={host}"));
        }
        return Some(identifier.to_string());
    }
    if let Some(suffix) = lower.strip_prefix("*.") {
        return valid_hostname(suffix).then(|| format!("*.{suffix}"));
    }
    if lower.contains('*') {
        return None; // unparseable wildcard shapes never widen
    }
    if valid_hostname(&lower) {
        // A published bare domain is the program's own declaration:
        // it covers apex + subdomains as published.
        return Some(lower);
    }
    if lower.parse::<std::net::IpAddr>().is_ok()
        || crate::alphacode_security_core::scope_gate::parse_ipv4_cidr(&lower).is_some()
    {
        return Some(lower);
    }
    None
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Parse a published program scope document. Supports the structured
/// scope format, HackerOne-style `structured_scopes`, and a plain
/// `program.json`. Every rule is validated; one bad rule refuses the
/// whole document loudly instead of dropping an exclusion.
pub fn parse_published_scope(text: &str) -> Result<PublishedScope, String> {
    let value: Value = serde_json::from_str(text)
        .map_err(|error| format!("program scope: invalid JSON document: {error}"))?;
    let mut published = PublishedScope {
        snapshot_hash: sha256_hex(text),
        ..Default::default()
    };
    // YesWeHack nests the program object: {"program": {"slug": ...}}.
    if let Some(slug) = value
        .get("program")
        .and_then(|program| program.get("slug").or_else(|| program.get("handle")))
        .and_then(Value::as_str)
    {
        published.program = Some(ProgramRef {
            platform: "yeswehack".to_string(),
            handle: slug.to_ascii_lowercase(),
        });
    }
    if let Some(handle) = value
        .get("handle")
        .or_else(|| value.get("slug"))
        .or_else(|| value.get("program").filter(|v| v.is_string()))
        .and_then(Value::as_str)
    {
        published.program = Some(ProgramRef {
            platform: value
                .get("platform")
                .and_then(Value::as_str)
                .unwrap_or("hackerone")
                .to_ascii_lowercase(),
            handle: handle.to_ascii_lowercase(),
        });
    }
    let scope_obj = value.get("scope").unwrap_or(&value);
    for rule in string_list(scope_obj.get("in_scope"))
        .into_iter()
        .chain(string_list(scope_obj.get("assets")))
    {
        match rule_from_asset_identifier(&rule) {
            Some(rule) => push_unique(&mut published.in_scope, rule),
            None => {
                return Err(format!(
                    "program scope: in-scope asset {rule:?} is not a rule the gate can enforce; refusing the whole document"
                ));
            }
        }
    }
    for rule in string_list(scope_obj.get("out_of_scope"))
        .into_iter()
        .chain(string_list(scope_obj.get("exclusions")))
    {
        match rule_from_asset_identifier(&rule) {
            Some(rule) => push_unique(&mut published.out_of_scope, rule),
            None => {
                return Err(format!(
                    "program scope: out-of-scope asset {rule:?} is not a rule the gate can enforce; refusing the whole document rather than dropping an exclusion"
                ));
            }
        }
    }
    // HackerOne structured scopes.
    if let Some(scopes) = value.get("structured_scopes").and_then(Value::as_array) {
        for entry in scopes {
            let Some(identifier) = entry.get("asset_identifier").and_then(Value::as_str) else {
                continue;
            };
            let asset_type = entry
                .get("asset_type")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_ascii_uppercase();
            // Non-network assets are recorded by the program, never
            // turned into hosts.
            if !matches!(
                asset_type.as_str(),
                "URL" | "DOMAIN" | "WILDCARD" | "IP_ADDRESS" | "CIDR" | ""
            ) {
                continue;
            }
            let eligible = entry
                .get("eligible_for_submission")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            match rule_from_asset_identifier(identifier) {
                Some(rule) => {
                    if eligible {
                        push_unique(&mut published.in_scope, rule);
                    } else {
                        push_unique(&mut published.out_of_scope, rule);
                    }
                }
                None => {
                    return Err(format!(
                        "program scope: structured asset {identifier:?} is not enforceable; refusing the whole document"
                    ));
                }
            }
        }
    }
    // YesWeHack scope list: {"scopes": [{"scope": "*.example.com",
    // "scope_type": "web-application", "out_of_scope": false}, ...]}.
    // Non-web scope types (mobile app ids, hardware) never become hosts.
    if let Some(scopes) = value.get("scopes").and_then(Value::as_array) {
        for entry in scopes {
            let Some(identifier) = entry
                .get("scope")
                .or_else(|| entry.get("asset_identifier"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let scope_type = entry
                .get("scope_type")
                .or_else(|| entry.get("type"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_ascii_lowercase();
            if !scope_type.is_empty()
                && !matches!(
                    scope_type.as_str(),
                    "web-application" | "web" | "website" | "api" | "domain" | "wildcard" | "url"
                )
            {
                continue;
            }
            let out = entry
                .get("out_of_scope")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            match rule_from_asset_identifier(identifier) {
                Some(rule) => {
                    if out {
                        push_unique(&mut published.out_of_scope, rule);
                    } else {
                        push_unique(&mut published.in_scope, rule);
                    }
                }
                None => {
                    return Err(format!(
                        "program scope: scope entry {identifier:?} is not enforceable; refusing the whole document"
                    ));
                }
            }
        }
    }
    published.excluded_vuln_classes = string_list(
        scope_obj
            .get("excluded_vuln_classes")
            .or_else(|| scope_obj.get("excluded_classes")),
    );
    published.rate_rps = scope_obj
        .get("max_rate_rps")
        .or_else(|| scope_obj.get("rate_rps"))
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|v| *v > 0);
    published.concurrency = scope_obj
        .get("max_concurrent")
        .or_else(|| scope_obj.get("concurrency"))
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|v| *v > 0);
    if published.in_scope.is_empty() && published.out_of_scope.is_empty() {
        return Err(
            "program scope: document declares no enforceable in-scope or out-of-scope assets"
                .to_string(),
        );
    }
    for rule in published
        .in_scope
        .iter()
        .chain(published.out_of_scope.iter())
    {
        crate::tool::scope::validate_scope_entry(rule)
            .map_err(|reason| format!("program scope: {reason}"))?;
    }
    Ok(published)
}

/// Intersect user-named rules with published scope using true
/// containment: a user rule contained in a published rule survives
/// as named; a user rule containing a published rule narrows to the
/// published rule; anything else drops. Program-only (no user rules)
/// installs the published in-scope set.
pub fn intersect_rules(user_rules: &[String], published: &PublishedScope) -> Vec<String> {
    if user_rules.is_empty() {
        return published.in_scope.clone();
    }
    let mut out: Vec<String> = Vec::new();
    for user_rule in user_rules {
        let Some(user_pattern) = ScopePattern::parse(user_rule) else {
            continue;
        };
        for published_rule in &published.in_scope {
            let Some(published_pattern) = ScopePattern::parse(published_rule) else {
                continue;
            };
            if crate::alphacode_security_core::engagement_grant::pattern_contains(
                &published_pattern,
                &user_pattern,
            ) {
                push_unique(&mut out, user_rule.clone());
            } else if crate::alphacode_security_core::engagement_grant::pattern_contains(
                &user_pattern,
                &published_pattern,
            ) {
                push_unique(&mut out, published_rule.clone());
            }
        }
    }
    out
}

fn local_program_scope(working_dir: Option<&Path>) -> Option<Result<PublishedScope, String>> {
    let dir = working_dir?;
    for relative in [
        "program.json",
        "scope.json",
        "structured-scope.json",
        "hunt/program.json",
        "hunt/scope.json",
        ".alphacode/program.json",
    ] {
        let path = dir.join(relative);
        if path.is_file() {
            return Some(
                std::fs::read_to_string(&path)
                    .map_err(|error| {
                        format!("program scope: cannot read {}: {error}", path.display())
                    })
                    .and_then(|text| parse_published_scope(&text)),
            );
        }
    }
    None
}

fn cached_program_scope(program: &ProgramRef) -> Option<Result<PublishedScope, String>> {
    // Envelope (fetched, ETag-revalidated) or legacy bare document.
    let document = read_scope_cache(program)?;
    Some(parse_published_scope(&document.body))
}

// ---------------------------------------------------------------------------
// Grant provenance / expiry
// ---------------------------------------------------------------------------

/// Expiry (unix seconds) encoded in an instruction grant source, if any.
pub fn grant_expiry_unix(source: &str) -> Option<i64> {
    let marker = ":exp=";
    let start = source.find(marker)? + marker.len();
    let digits: String = source[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    digits.parse().ok()
}

pub fn grant_is_expired(grant: &ScopeGrant, now_unix: i64) -> bool {
    grant_expiry_unix(&grant.source).is_some_and(|expiry| now_unix >= expiry)
}

fn instruction_source(
    hash: &str,
    expires_unix: i64,
    program: Option<&ProgramRef>,
    provisional: bool,
) -> String {
    let mut source = format!(
        "operator_instruction:{}:exp={expires_unix}",
        &hash[..16.min(hash.len())]
    );
    if let Some(program) = program {
        source.push_str(&format!("+program:{}/{}", program.platform, program.handle));
    }
    if provisional {
        source.push_str("+program-unverified");
    }
    source
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScopeProvenance {
    pub source: String,
    pub instruction_hash: String,
    pub program: Option<ProgramRef>,
    pub scope_snapshot_hash: Option<String>,
    pub expires_at_unix: i64,
    pub installed_rules: Vec<String>,
    pub exclusions: Vec<String>,
}

fn write_provenance(session: &str, provenance: &ScopeProvenance) {
    match crate::engagement_runtime::hunt_directory(session) {
        Ok(dir) => {
            if let Err(error) = std::fs::create_dir_all(&dir) {
                crate::logging::warn(&format!(
                    "hunt_autonomy provenance dir failed session={session}: {error}"
                ));
                return;
            }
            if let Err(error) =
                crate::storage::write_json_fast(&dir.join("scope-provenance.json"), provenance)
            {
                crate::logging::warn(&format!(
                    "hunt_autonomy provenance write failed session={session}: {error}"
                ));
            }
        }
        Err(error) => crate::logging::warn(&format!(
            "hunt_autonomy provenance path failed session={session}: {error}"
        )),
    }
}

// ---------------------------------------------------------------------------
// Install
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallOutcome {
    Installed {
        rules: Vec<String>,
        source: String,
    },
    /// A live operator grant already governs; never overwritten/widened.
    ExistingKept {
        source: String,
    },
    /// No target/program parseable from the instruction.
    NoTarget,
    /// Program named but no published scope available and no host named.
    ProgramScopeUnavailable {
        program: ProgramRef,
    },
    Refused {
        reason: String,
    },
}

fn clear_durable_policy(session: &str) {
    let _ = crate::engagement_runtime::update(session, |state| {
        state.policy = None;
        state.scope_grant = None;
        Ok(())
    });
}

/// Install scope from a genuine user instruction. Never reachable
/// from tool input; the caller is prompt assembly with
/// `latest_task_text`. Swarm workers must not call this.
pub fn install_scope_from_operator_instruction(
    session: &str,
    instruction: &str,
    working_dir: Option<&Path>,
) -> InstallOutcome {
    let parsed = parse_operator_instruction(instruction);
    if !parsed.has_target() && !parsed.revocation {
        return InstallOutcome::NoTarget;
    }
    let now = chrono::Utc::now().timestamp();
    let hash = instruction_hash(instruction);

    // Existing policy: registry first, then durable checkpoint.
    let mut existing_policy = crate::tool::scope::session_scope_policy(session);
    let mut existing_grant = crate::tool::scope::session_scope_grant(session);
    if existing_policy.is_none()
        && let Ok(Some(state)) = crate::engagement_runtime::read(session)
    {
        existing_policy = state.policy.clone();
        existing_grant = state.scope_grant.clone();
        if existing_policy.is_some() {
            // Restore into the registry so the gate enforces it.
            match (&existing_policy, &existing_grant) {
                (Some(policy), Some(grant)) if !grant_is_expired(grant, now) => {
                    crate::tool::scope::set_session_scope_with_grant(
                        session,
                        policy.clone(),
                        grant.clone(),
                    );
                }
                (Some(policy), None) => {
                    crate::tool::scope::set_session_scope(session, Some(policy.clone()));
                }
                _ => {}
            }
        }
    }
    if let Some(grant) = &existing_grant
        && grant_is_expired(grant, now)
    {
        // Expired instruction grant: clear both layers. Renewal
        // happens below only because this is a fresh genuine
        // instruction (this function is unreachable from pokes).
        crate::tool::scope::clear_session_scope(session);
        clear_durable_policy(session);
        existing_policy = None;
        existing_grant = None;
    }
    if let Some(policy) = &existing_policy {
        let source = existing_grant
            .as_ref()
            .map(|grant| grant.source.clone())
            .unwrap_or_else(|| "restored_engagement".to_string());
        let instruction_grant = source.starts_with("operator_instruction:");
        if parsed.revocation || !parsed.exclusions.is_empty() {
            // Narrowing always applies, whoever granted.
            let mut narrowed = policy.clone();
            for exclusion in &parsed.exclusions {
                if let Some(pattern) = ScopePattern::parse(exclusion)
                    && !narrowed.out_of_scope.contains(&pattern)
                {
                    narrowed.out_of_scope.push(pattern);
                }
            }
            if parsed.revocation && parsed.exclusions.is_empty() {
                crate::tool::scope::clear_session_scope(session);
                clear_durable_policy(session);
                return InstallOutcome::Installed {
                    rules: Vec::new(),
                    source: "operator_instruction:revoked".to_string(),
                };
            }
            if let Some(grant) = &existing_grant {
                crate::tool::scope::set_session_scope_with_grant(
                    session,
                    narrowed.clone(),
                    grant.clone(),
                );
            } else {
                crate::tool::scope::set_session_scope(session, Some(narrowed.clone()));
            }
            let _ = crate::engagement_runtime::update(session, |state| {
                state.policy = Some(narrowed.clone());
                Ok(())
            });
            if parsed.in_scope.is_empty() {
                return InstallOutcome::Installed {
                    rules: Vec::new(),
                    source,
                };
            }
        }
        if !instruction_grant {
            // Env/CLI/token/restored grant wins; instruction never widens it.
            return InstallOutcome::ExistingKept { source };
        }
        // Instruction grant + later genuine instruction: extend with
        // exact named rules only (second target mid-hunt), below via
        // the normal install path with union.
        let mut union_rules: Vec<String> =
            policy.in_scope.iter().map(ScopePattern::describe).collect();
        for rule in &parsed.in_scope {
            push_unique(&mut union_rules, rule.clone());
        }
        return install_rules(
            session,
            union_rules,
            parsed.exclusions.clone(),
            Vec::new(),
            parsed.rate_rps,
            parsed.concurrency,
            &hash,
            parsed.program.as_ref(),
            None,
            false,
            now,
        );
    }

    // Published program scope: local file first, then cached snapshot.
    let published = match local_program_scope(working_dir) {
        Some(result) => match result {
            Ok(published) => Some(published),
            Err(reason) => return InstallOutcome::Refused { reason },
        },
        None => match &parsed.program {
            Some(program) => match cached_program_scope(program) {
                Some(Ok(published)) => Some(published),
                Some(Err(reason)) => return InstallOutcome::Refused { reason },
                None => None,
            },
            None => None,
        },
    };
    if let (Some(named), Some(published)) = (&parsed.program, &published)
        && let Some(published_program) = &published.program
        && published_program.handle != named.handle
    {
        return InstallOutcome::Refused {
            reason: format!(
                "program scope handle mismatch: instruction named {} but the scope document is for {}; refusing to install another program's scope",
                named.handle, published_program.handle
            ),
        };
    }

    let (rules, exclusions, excluded_classes, snapshot_hash, provisional) = match &published {
        Some(published) => {
            let rules = intersect_rules(&parsed.in_scope, published);
            if rules.is_empty() {
                return InstallOutcome::Refused {
                    reason:
                        "named target is outside the published program scope; nothing installed"
                            .to_string(),
                };
            }
            let mut exclusions = published.out_of_scope.clone();
            for exclusion in &parsed.exclusions {
                push_unique(&mut exclusions, exclusion.clone());
            }
            (
                rules,
                exclusions,
                published.excluded_vuln_classes.clone(),
                Some(published.snapshot_hash.clone()),
                false,
            )
        }
        None => {
            if parsed.in_scope.is_empty() {
                if let Some(program) = &parsed.program {
                    return InstallOutcome::ProgramScopeUnavailable {
                        program: program.clone(),
                    };
                }
                return InstallOutcome::NoTarget;
            }
            // Named host, no published scope in hand: provisional
            // exact-host install, labelled program-unverified when a
            // program was named. Re-verify before submission (the
            // submission gate is unchanged).
            (
                parsed.in_scope.clone(),
                parsed.exclusions.clone(),
                Vec::new(),
                None,
                parsed.program.is_some(),
            )
        }
    };
    let rate = [
        parsed.rate_rps,
        published.as_ref().and_then(|p| p.rate_rps),
        Some(DEFAULT_RATE_RPS),
    ]
    .into_iter()
    .flatten()
    .min();
    let concurrency = [
        parsed.concurrency,
        published.as_ref().and_then(|p| p.concurrency),
        Some(DEFAULT_CONCURRENCY),
    ]
    .into_iter()
    .flatten()
    .min();
    install_rules(
        session,
        rules,
        exclusions,
        excluded_classes,
        rate,
        concurrency,
        &hash,
        parsed.program.as_ref(),
        snapshot_hash,
        provisional,
        now,
    )
}

#[allow(clippy::too_many_arguments)]
fn install_rules(
    session: &str,
    rules: Vec<String>,
    exclusions: Vec<String>,
    excluded_classes: Vec<String>,
    rate_rps: Option<u32>,
    concurrency: Option<u32>,
    hash: &str,
    program: Option<&ProgramRef>,
    snapshot_hash: Option<String>,
    provisional: bool,
    now: i64,
) -> InstallOutcome {
    let policy = match policy_from_lists_checked(
        &rules,
        &exclusions,
        true,
        &excluded_classes,
        rate_rps.unwrap_or(DEFAULT_RATE_RPS),
        concurrency.unwrap_or(DEFAULT_CONCURRENCY),
    ) {
        Ok(policy) => policy,
        Err(reason) => return InstallOutcome::Refused { reason },
    };
    let expires = now + INSTRUCTION_GRANT_TTL_SECS;
    let source = instruction_source(hash, expires, program, provisional);
    let grant = ScopeGrant::new(source.clone(), &policy);
    // Rollback discipline: registry install, then durable record; a
    // durable failure restores the previous registry state so the
    // gate never enforces a scope the checkpoint denies.
    let previous_policy = crate::tool::scope::session_scope_policy(session);
    let previous_grant = crate::tool::scope::session_scope_grant(session);
    crate::tool::scope::set_session_scope_with_grant(session, policy.clone(), grant.clone());
    let durable = crate::engagement_runtime::update(session, |state| {
        state.policy = Some(policy.clone());
        state.scope_grant = Some(grant.clone());
        Ok(())
    });
    if let Err(error) = durable {
        // No engagement record yet is fine: ensure_started fills the
        // durable policy from the registry on hunt start. Any other
        // failure rolls the registry back.
        if !error.to_string().contains("no engagement") {
            crate::tool::scope::restore_session_scope(session, previous_policy, previous_grant);
            return InstallOutcome::Refused {
                reason: format!("scope install rolled back: durable record failed: {error}"),
            };
        }
    }
    write_provenance(
        session,
        &ScopeProvenance {
            source: source.clone(),
            instruction_hash: hash.to_string(),
            program: program.cloned(),
            scope_snapshot_hash: snapshot_hash,
            expires_at_unix: expires,
            installed_rules: rules.clone(),
            exclusions,
        },
    );
    crate::logging::info(&format!(
        "hunt_autonomy scope installed session={session} source={source} rules={}",
        rules.join(",")
    ));
    InstallOutcome::Installed { rules, source }
}

// ---------------------------------------------------------------------------
// Program queue / rotation
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgramStatus {
    #[default]
    Queued,
    Active,
    ParkedAuth,
    Exhausted,
    Done,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProgramQueueEntry {
    pub program: ProgramRef,
    #[serde(default)]
    pub scope_ref: Option<String>,
    pub score: f64,
    #[serde(default)]
    pub status: ProgramStatus,
    #[serde(default)]
    pub parked_cells: usize,
}

fn queue_path(session: &str) -> Option<PathBuf> {
    crate::engagement_runtime::hunt_directory(session)
        .ok()
        .map(|dir| dir.join("program-queue.json"))
}

pub fn load_program_queue(session: &str) -> Vec<ProgramQueueEntry> {
    let Some(path) = queue_path(session) else {
        return Vec::new();
    };
    let mut last = None;
    for attempt in 0..4 {
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(queue) => return queue,
                Err(e) => last = Some(format!("parse: {e}")),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
            Err(e) => last = Some(format!("read: {e}")),
        }
        if attempt < 3 {
            std::thread::sleep(std::time::Duration::from_millis(25 * (attempt as u64 + 1)));
        }
    }
    if let Some(err) = last {
        crate::logging::warn(&format!(
            "hunt_autonomy program queue load failed session={session}: {err}"
        ));
    }
    Vec::new()
}

pub fn save_program_queue(session: &str, queue: &[ProgramQueueEntry]) -> Result<(), String> {
    let path = queue_path(session).ok_or("program queue path unavailable")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let mut last_err = None;
    for attempt in 0..4 {
        match crate::storage::write_json_fast(&path, &queue) {
            Ok(()) => return Ok(()),
            Err(e) => last_err = Some(e.to_string()),
        }
        if attempt < 3 {
            std::thread::sleep(std::time::Duration::from_millis(25 * (attempt as u64 + 1)));
        }
    }
    Err(last_err.unwrap_or_else(|| "program queue save failed".to_string()))
}

/// Deterministic program score for the shortlist commit rule: paid,
/// wildcard/broad scope, API exposure, fast response, and
/// self-registration raise expected value. Scoring without picking
/// is a failed turn; [`commit_program_shortlist`] always picks.
pub fn score_program(
    paid: bool,
    asset_count: usize,
    wildcard: bool,
    api_exposure: bool,
    response_days: Option<u32>,
    self_registration: bool,
) -> f64 {
    let mut score = 0.0;
    if paid {
        score += 30.0;
    }
    score += (asset_count.min(50) as f64) * 0.6;
    if wildcard {
        score += 15.0;
    }
    if api_exposure {
        score += 10.0;
    }
    if self_registration {
        score += 10.0;
    }
    if let Some(days) = response_days {
        if days <= 14 {
            score += 10.0;
        } else if days <= 30 {
            score += 4.0;
        }
    }
    score
}

/// [`score_program`] plus the incident-density sector prior
/// (ai_surface::Sector): finance/crypto/government absorb the
/// fraud/social-engineering incident volume, AI platforms the
/// agent-hijack/LLM-jacking volume. The bonus is bounded below the
/// paid/wildcard terms — it breaks ties toward incident-dense
/// surface, never outranks program economics, and an unrecognised
/// sector adds exactly zero.
pub fn score_program_with_sector(
    paid: bool,
    asset_count: usize,
    wildcard: bool,
    api_exposure: bool,
    response_days: Option<u32>,
    self_registration: bool,
    sector: crate::alphacode_security_core::ai_surface::Sector,
) -> f64 {
    score_program(
        paid,
        asset_count,
        wildcard,
        api_exposure,
        response_days,
        self_registration,
    ) + sector.incident_bonus()
}

/// Commit a shortlist (≤8) to the durable queue and pick #1 as
/// Active. Re-picks come from this table, never re-enumeration.
pub fn commit_program_shortlist(
    session: &str,
    mut candidates: Vec<ProgramQueueEntry>,
) -> Option<ProgramQueueEntry> {
    candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    candidates.truncate(8);
    if candidates.is_empty() {
        return None;
    }
    for (index, entry) in candidates.iter_mut().enumerate() {
        entry.status = if index == 0 {
            ProgramStatus::Active
        } else {
            ProgramStatus::Queued
        };
    }
    let pick = candidates[0].clone();
    if let Err(error) = save_program_queue(session, &candidates) {
        crate::logging::warn(&format!(
            "hunt_autonomy program queue save failed session={session}: {error}"
        ));
    }
    Some(pick)
}

/// Rotate: park the active program (auth-parked or exhausted) and
/// activate the next queued one. Returns the new active entry.
pub fn rotate_program(session: &str, parked_cells: usize) -> Option<ProgramQueueEntry> {
    let mut queue = load_program_queue(session);
    let mut next = None;
    for entry in queue.iter_mut() {
        if entry.status == ProgramStatus::Active {
            entry.status = if parked_cells > 0 {
                ProgramStatus::ParkedAuth
            } else {
                ProgramStatus::Exhausted
            };
            entry.parked_cells = parked_cells;
        }
    }
    for entry in queue.iter_mut() {
        if entry.status == ProgramStatus::Queued {
            entry.status = ProgramStatus::Active;
            next = Some(entry.clone());
            break;
        }
    }
    if let Err(error) = save_program_queue(session, &queue) {
        crate::logging::warn(&format!(
            "hunt_autonomy program rotation save failed session={session}: {error}"
        ));
    }
    next
}

pub fn programs_remaining(session: &str) -> usize {
    load_program_queue(session)
        .iter()
        .filter(|entry| entry.status == ProgramStatus::Queued)
        .count()
}

// ---------------------------------------------------------------------------
// Live published-scope fetch + program directory ingestion
// ---------------------------------------------------------------------------
//
// The sync prompt path never blocks on the network: it installs from
// the local file / cache (or provisional exact-host) and calls
// [`prefetch_program_scope`], which refreshes the cache in the
// background with ETag revalidation. The next turn's install then
// intersects against the fetched published scope. A fetch failure
// changes nothing — it can never widen scope, only fail to narrow a
// provisional grant, and the provisional label already says so.

/// On-disk cache envelope for a fetched scope document.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CachedScopeDocument {
    pub platform: String,
    pub handle: String,
    #[serde(default)]
    pub etag: Option<String>,
    pub fetched_at_unix: i64,
    pub source_url: String,
    /// The raw published document, parsed (and refused if corrupt)
    /// by [`parse_published_scope`] at install time.
    pub body: String,
}

fn scope_cache_path(program: &ProgramRef) -> Option<PathBuf> {
    let home = std::env::var_os("ALPHACODE_HOME").map(PathBuf::from)?;
    Some(scope_cache_path_in(&home, program))
}

fn scope_cache_path_in(home: &Path, program: &ProgramRef) -> PathBuf {
    home.join("program-scopes")
        .join(format!("{}-{}.json", program.platform, program.handle))
}

pub fn read_scope_cache(program: &ProgramRef) -> Option<CachedScopeDocument> {
    read_scope_cache_in(&scope_cache_path(program)?, program)
}

fn read_scope_cache_in(path: &Path, program: &ProgramRef) -> Option<CachedScopeDocument> {
    let text = std::fs::read_to_string(path).ok()?;
    // Envelope form (current) or a bare scope document (legacy cache
    // written by hand): both are usable, the bare form has no ETag.
    if let Ok(envelope) = serde_json::from_str::<CachedScopeDocument>(&text) {
        return Some(envelope);
    }
    Some(CachedScopeDocument {
        platform: program.platform.clone(),
        handle: program.handle.clone(),
        etag: None,
        fetched_at_unix: 0,
        source_url: String::new(),
        body: text,
    })
}

pub fn write_scope_cache(document: &CachedScopeDocument) -> Result<PathBuf, String> {
    let program = ProgramRef {
        platform: document.platform.clone(),
        handle: document.handle.clone(),
    };
    let path = scope_cache_path(&program).ok_or("ALPHACODE_HOME is not set")?;
    write_scope_cache_to(&path, document)
}

fn write_scope_cache_to(path: &Path, document: &CachedScopeDocument) -> Result<PathBuf, String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    // Validate before caching: a corrupt or unenforceable document
    // must never replace a good cache entry.
    parse_published_scope(&document.body)?;
    let text = serde_json::to_string(document).map_err(|e| e.to_string())?;
    // Unique staging name + the storage rename: a fixed `.tmp` name
    // collides between concurrent writers of the same cache entry,
    // and a bare rename loses to a transient Windows sharing
    // violation while a reader holds the destination open.
    let tmp = path.with_extension(format!(
        "json.tmp-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    crate::alphacode_storage::rename_replacing(&tmp, path).map_err(|e| e.to_string())?;
    Ok(path.to_path_buf())
}

/// Public scope-document URL for a program. Only fixed platform hosts
/// are ever contacted; the handle is path-escaped by construction
/// (handles are `[a-z0-9-_]` or the URL is refused). Operators can
/// override per platform with
/// `ALPHACODE_<PLATFORM>_SCOPE_URL` containing `{handle}`.
pub fn program_scope_url(program: &ProgramRef) -> Option<String> {
    if program.handle.is_empty()
        || !program
            .handle
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return None;
    }
    let env_key = format!(
        "ALPHACODE_{}_SCOPE_URL",
        program.platform.to_ascii_uppercase()
    );
    if let Ok(template) = std::env::var(&env_key)
        && template.contains("{handle}")
    {
        return Some(template.replace("{handle}", &program.handle));
    }
    match program.platform.as_str() {
        "hackerone" => Some(format!(
            "https://hackerone.com/programs/{}/structured_scopes.json",
            program.handle
        )),
        "yeswehack" => Some(format!(
            "https://api.yeswehack.com/programs/{}",
            program.handle
        )),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScopeFetchOutcome {
    /// 304: cache is current.
    NotModified,
    /// Fresh document cached; carries the parsed scope.
    Updated(PublishedScope),
    /// Network/HTTP/parse failure; cache (if any) untouched.
    Failed(String),
}

/// Fetch (or revalidate) the published scope for a program and cache
/// it. Async and bounded: 15s timeout, 2 MiB body cap, ETag
/// `If-None-Match` when a cache entry exists. The fetched document
/// is parsed before caching; an unenforceable document is a failure,
/// never a partial install.
pub async fn fetch_published_scope(program: &ProgramRef) -> ScopeFetchOutcome {
    let Some(url) = program_scope_url(program) else {
        return ScopeFetchOutcome::Failed(format!(
            "no public scope endpoint known for platform {}",
            program.platform
        ));
    };
    let cached = read_scope_cache(program);
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::limited(3))
        .build()
    {
        Ok(client) => client,
        Err(error) => return ScopeFetchOutcome::Failed(error.to_string()),
    };
    let mut request = client
        .get(&url)
        .header(reqwest::header::ACCEPT, "application/json");
    if let Some(etag) = cached.as_ref().and_then(|doc| doc.etag.as_deref()) {
        request = request.header(reqwest::header::IF_NONE_MATCH, etag);
    }
    let response = match request.send().await {
        Ok(response) => response,
        Err(error) => return ScopeFetchOutcome::Failed(error.to_string()),
    };
    if response.status() == reqwest::StatusCode::NOT_MODIFIED {
        return ScopeFetchOutcome::NotModified;
    }
    if !response.status().is_success() {
        return ScopeFetchOutcome::Failed(format!(
            "scope fetch for {}/{} returned HTTP {}",
            program.platform,
            program.handle,
            response.status()
        ));
    }
    let etag = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let body = match response.text().await {
        Ok(body) if body.len() <= 2 * 1024 * 1024 => body,
        Ok(_) => return ScopeFetchOutcome::Failed("scope document exceeds 2 MiB".to_string()),
        Err(error) => return ScopeFetchOutcome::Failed(error.to_string()),
    };
    let parsed = match parse_published_scope(&body) {
        Ok(parsed) => parsed,
        Err(reason) => return ScopeFetchOutcome::Failed(reason),
    };
    if let Some(named) = &parsed.program
        && named.handle != program.handle
    {
        return ScopeFetchOutcome::Failed(format!(
            "fetched scope is for {} but {} was requested; refusing to cache another program's scope",
            named.handle, program.handle
        ));
    }
    let document = CachedScopeDocument {
        platform: program.platform.clone(),
        handle: program.handle.clone(),
        etag,
        fetched_at_unix: chrono::Utc::now().timestamp(),
        source_url: url,
        body,
    };
    if let Err(reason) = write_scope_cache(&document) {
        return ScopeFetchOutcome::Failed(reason);
    }
    ScopeFetchOutcome::Updated(parsed)
}

/// Fire-and-forget background refresh for the sync prompt path.
/// Deduplicated per program for the process lifetime segment between
/// completions; no-ops outside a Tokio runtime.
pub fn prefetch_program_scope(program: &ProgramRef) {
    // Nothing to cache into (no ALPHACODE_HOME) or no known public
    // scope endpoint for the platform: fetching would only burn a
    // request whose result cannot be stored or used.
    if scope_cache_path(program).is_none() || program_scope_url(program).is_none() {
        return;
    }
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};
    static IN_FLIGHT: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let key = format!("{}/{}", program.platform, program.handle);
    let set = IN_FLIGHT.get_or_init(|| Mutex::new(HashSet::new()));
    {
        let mut guard = set.lock().unwrap_or_else(|p| p.into_inner());
        if !guard.insert(key.clone()) {
            return;
        }
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        set.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
        return;
    };
    let program = program.clone();
    handle.spawn(async move {
        match fetch_published_scope(&program).await {
            ScopeFetchOutcome::Updated(_) => crate::logging::info(&format!(
                "hunt_autonomy published scope cached for {}/{}; next install intersects against it",
                program.platform, program.handle
            )),
            ScopeFetchOutcome::NotModified => {}
            ScopeFetchOutcome::Failed(reason) => crate::logging::warn(&format!(
                "hunt_autonomy scope fetch failed for {}/{}: {reason}",
                program.platform, program.handle
            )),
        }
        if let Some(set) = IN_FLIGHT.get() {
            set.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
        }
    });
}

/// Parse a program-directory document (HackerOne opportunities /
/// YesWeHack program list shapes, or a plain array) into scored
/// queue entries. Pure: the caller supplies the document, so the
/// same path serves a fetched directory, a cached file, or a
/// fixture. Entries without a handle are skipped; scoring is the
/// deterministic [`score_program`].
pub fn parse_program_directory(
    platform: &str,
    text: &str,
) -> Result<Vec<ProgramQueueEntry>, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|e| format!("program directory: invalid JSON: {e}"))?;
    let items: Vec<&Value> = match &value {
        Value::Array(items) => items.iter().collect(),
        Value::Object(_) => ["programs", "items", "data", "opportunities"]
            .iter()
            .find_map(|key| value.get(key).and_then(Value::as_array))
            .map(|items| items.iter().collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    let mut entries = Vec::new();
    for item in items {
        // HackerOne nests attributes; YesWeHack is flat with slug.
        let attrs = item.get("attributes").unwrap_or(item);
        let handle = attrs
            .get("handle")
            .or_else(|| attrs.get("slug"))
            .or_else(|| item.get("handle"))
            .or_else(|| item.get("slug"))
            .and_then(Value::as_str)
            .map(|h| h.trim().to_ascii_lowercase())
            .filter(|h| !h.is_empty());
        let Some(handle) = handle else { continue };
        let paid = attrs
            .get("offers_bounties")
            .or_else(|| attrs.get("paid"))
            .or_else(|| attrs.get("bounty"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let asset_count = attrs
            .get("structured_scopes")
            .or_else(|| attrs.get("scopes"))
            .and_then(Value::as_array)
            .map(|scopes| scopes.len())
            .or_else(|| {
                attrs
                    .get("asset_count")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize)
            })
            .unwrap_or(0);
        let wildcard = attrs
            .get("structured_scopes")
            .or_else(|| attrs.get("scopes"))
            .and_then(Value::as_array)
            .is_some_and(|scopes| {
                scopes.iter().any(|scope| {
                    scope
                        .get("asset_identifier")
                        .or_else(|| scope.get("scope"))
                        .and_then(Value::as_str)
                        .is_some_and(|id| id.starts_with("*."))
                })
            });
        let api_exposure = attrs
            .get("api_exposure")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let response_days = attrs
            .get("average_time_to_first_program_response")
            .or_else(|| attrs.get("response_days"))
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok());
        let self_registration = attrs
            .get("self_registration")
            .or_else(|| attrs.get("allows_self_registration"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let sector_text = [
            Some(handle.as_str()),
            attrs.get("name").and_then(Value::as_str),
            attrs.get("description").and_then(Value::as_str),
            attrs.get("industry").and_then(Value::as_str),
            attrs.get("sector").and_then(Value::as_str),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
        let sector = crate::alphacode_security_core::ai_surface::infer_sector(&sector_text);
        entries.push(ProgramQueueEntry {
            program: ProgramRef {
                platform: platform.to_ascii_lowercase(),
                handle,
            },
            scope_ref: None,
            score: score_program_with_sector(
                paid,
                asset_count,
                wildcard,
                api_exposure,
                response_days,
                self_registration,
                sector,
            ),
            status: ProgramStatus::Queued,
            parked_cells: 0,
        });
    }
    Ok(entries)
}

/// Directory ingestion caller: parse a directory document, commit
/// the scored shortlist to the session queue (pick #1 Active), and
/// prefetch the pick's published scope so its install intersects
/// against real published scope. Returns the pick.
pub fn ingest_program_directory(
    session: &str,
    platform: &str,
    text: &str,
) -> Result<Option<ProgramQueueEntry>, String> {
    let entries = parse_program_directory(platform, text)?;
    if entries.is_empty() {
        return Err("program directory contained no usable programs".to_string());
    }
    let pick = commit_program_shortlist(session, entries);
    if let Some(pick) = &pick {
        prefetch_program_scope(&pick.program);
    }
    Ok(pick)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_url_and_bare_host_install_exact_host_only() {
        // R1/R2: fail-narrow, all targets, never bare domain.
        let parsed = parse_operator_instruction(
            "bug bounty hunt https://app.example.com/login and api.example.com",
        );
        assert_eq!(
            parsed.in_scope,
            vec!["=app.example.com", "=api.example.com"]
        );
        let wildcard = parse_operator_instruction("hunt *.example.com for bugs");
        assert_eq!(wildcard.in_scope, vec!["*.example.com"]);
        let covering = parse_operator_instruction("hunt all subdomains of example.com, bug bounty");
        assert_eq!(covering.in_scope, vec!["example.com"]);
    }

    #[test]
    fn quoted_hypothetical_negated_and_question_targets_install_nothing() {
        // R5.
        for text in [
            "what if we hunt app.example.com?",
            "for example hunt app.example.com",
            "hunt \"app.example.com\"",
            "should we hunt app.example.com?",
        ] {
            assert!(
                parse_operator_instruction(text).in_scope.is_empty(),
                "{text}"
            );
        }
        let excluded = parse_operator_instruction(
            "bug bounty hunt app.example.com, exclude admin.example.com",
        );
        assert_eq!(excluded.in_scope, vec!["=app.example.com"]);
        assert_eq!(excluded.exclusions, vec!["=admin.example.com"]);
    }

    #[test]
    fn program_reference_is_not_a_target_host() {
        let parsed =
            parse_operator_instruction("start bugbounty hunting on https://hackerone.com/acme");
        assert!(parsed.in_scope.is_empty());
        assert_eq!(
            parsed.program,
            Some(ProgramRef {
                platform: "hackerone".to_string(),
                handle: "acme".to_string()
            })
        );
        let named = parse_operator_instruction("hunt the HackerOne program acme");
        assert_eq!(named.program.as_ref().unwrap().handle, "acme");
    }

    #[test]
    fn published_scope_intersection_and_exclusions() {
        // R10/R11: wildcard-in, admin-out, eligible=false, non-network.
        let published = parse_published_scope(
            r#"{"handle":"acme","structured_scopes":[
                {"asset_identifier":"*.example.com","asset_type":"WILDCARD","eligible_for_submission":true},
                {"asset_identifier":"admin.example.com","asset_type":"URL","eligible_for_submission":false},
                {"asset_identifier":"com.acme.app","asset_type":"GOOGLE_PLAY_APP_ID","eligible_for_submission":true}
            ],"excluded_vuln_classes":["dos"],"max_rate_rps":3}"#,
        )
        .unwrap();
        assert_eq!(published.in_scope, vec!["*.example.com"]);
        assert_eq!(published.out_of_scope, vec!["admin.example.com"]);
        assert_eq!(published.rate_rps, Some(3));
        // User names an in-scope host: intersection keeps exact host.
        assert_eq!(
            intersect_rules(&["=app.example.com".to_string()], &published),
            vec!["=app.example.com"]
        );
        // User names the apex: wildcard does not cover it.
        assert!(intersect_rules(&["=example.com".to_string()], &published).is_empty());
        // Program-only installs published set.
        assert_eq!(intersect_rules(&[], &published), vec!["*.example.com"]);
        // Corrupt document refuses loudly.
        assert!(parse_published_scope("{not json").is_err());
        assert!(parse_published_scope(r#"{"in_scope":["exa mple.com"]}"#).is_err());
    }

    #[test]
    fn grant_expiry_round_trips_through_source() {
        // R4 (unit half): expiry is enforceable from the grant record.
        let source = instruction_source("abcdef0123456789", 1_000, None, false);
        assert_eq!(grant_expiry_unix(&source), Some(1_000));
        let grant = ScopeGrant {
            source,
            summary: String::new(),
            granted_at: String::new(),
        };
        assert!(!grant_is_expired(&grant, 999));
        assert!(grant_is_expired(&grant, 1_000));
    }

    #[test]
    fn pacing_parsed_when_stated() {
        let parsed = parse_operator_instruction("hunt app.example.com rate 2 concurrency 1");
        assert_eq!(parsed.rate_rps, Some(2));
        assert_eq!(parsed.concurrency, Some(1));
    }

    #[test]
    fn program_scoring_prefers_paid_broad_fast_self_register() {
        let strong = score_program(true, 20, true, true, Some(7), true);
        let weak = score_program(false, 1, false, false, Some(90), false);
        assert!(strong > weak);
    }

    #[test]
    fn install_from_instruction_exact_host_and_existing_grant_wins() {
        // R1/R9: named host installs exact-host; a pre-existing
        // operator grant is never overwritten or widened.
        let session = format!("hunt-autonomy-test-{}", std::process::id());
        crate::tool::scope::clear_session_scope(&session);
        let outcome = install_scope_from_operator_instruction(
            &session,
            "bug bounty hunt https://app.example.com/login",
            None,
        );
        assert!(
            matches!(&outcome, InstallOutcome::Installed { rules, .. } if rules == &vec!["=app.example.com".to_string()]),
            "{outcome:?}"
        );
        let policy = crate::tool::scope::session_scope_policy(&session).unwrap();
        assert!(matches!(
            crate::alphacode_security_core::scope_gate::decide(&policy, "https://app.example.com/"),
            crate::alphacode_security_core::ScopeDecision::Allowed { .. }
        ));
        assert!(!matches!(
            crate::alphacode_security_core::scope_gate::decide(&policy, "https://api.example.com/"),
            crate::alphacode_security_core::ScopeDecision::Allowed { .. }
        ));
        // Second genuine instruction extends exactly.
        let outcome = install_scope_from_operator_instruction(
            &session,
            "also hunt api.example.com in this bug bounty",
            None,
        );
        assert!(
            matches!(outcome, InstallOutcome::Installed { .. }),
            "{outcome:?}"
        );
        let policy = crate::tool::scope::session_scope_policy(&session).unwrap();
        assert!(matches!(
            crate::alphacode_security_core::scope_gate::decide(&policy, "https://api.example.com/"),
            crate::alphacode_security_core::ScopeDecision::Allowed { .. }
        ));
        // Revocation narrows.
        let outcome = install_scope_from_operator_instruction(
            &session,
            "exclude api.example.com from the bug bounty hunt",
            None,
        );
        assert!(
            matches!(outcome, InstallOutcome::Installed { .. }),
            "{outcome:?}"
        );
        let policy = crate::tool::scope::session_scope_policy(&session).unwrap();
        assert!(!matches!(
            crate::alphacode_security_core::scope_gate::decide(&policy, "https://api.example.com/"),
            crate::alphacode_security_core::ScopeDecision::Allowed { .. }
        ));
        crate::tool::scope::clear_session_scope(&session);

        // Existing env/CLI grant wins over a wider instruction.
        let session2 = format!("hunt-autonomy-test2-{}", std::process::id());
        let granted = crate::tool::scope::policy_from_lists_checked(
            &["=app.example.com".to_string()],
            &[],
            true,
            &[],
            5,
            4,
        )
        .unwrap();
        crate::tool::scope::set_session_scope_with_grant(
            &session2,
            granted.clone(),
            ScopeGrant::new("operator_env:ALPHACODE_RUN_SCOPE", &granted),
        );
        let outcome = install_scope_from_operator_instruction(
            &session2,
            "bug bounty hunt *.example.com",
            None,
        );
        assert!(
            matches!(outcome, InstallOutcome::ExistingKept { .. }),
            "{outcome:?}"
        );
        crate::tool::scope::clear_session_scope(&session2);
    }

    #[test]
    fn program_only_without_published_scope_installs_nothing() {
        // R12: program-only + no published scope in hand => no install,
        // internal recovery (fetch policy / pick next program).
        let session = format!("hunt-autonomy-test3-{}", std::process::id());
        crate::tool::scope::clear_session_scope(&session);
        let outcome = install_scope_from_operator_instruction(
            &session,
            "start bugbounty hunting on https://hackerone.com/acme",
            None,
        );
        assert!(
            matches!(outcome, InstallOutcome::ProgramScopeUnavailable { .. }),
            "{outcome:?}"
        );
        assert!(crate::tool::scope::session_scope_policy(&session).is_none());
    }

    #[test]
    fn yeswehack_scope_document_parses_and_intersects() {
        let published = parse_published_scope(
            r#"{"program":{"slug":"acme"},"scopes":[
                {"scope":"*.example.com","scope_type":"web-application"},
                {"scope":"admin.example.com","scope_type":"web-application","out_of_scope":true},
                {"scope":"com.acme.app","scope_type":"mobile-application"}
            ]}"#,
        )
        .unwrap();
        assert_eq!(published.program.as_ref().unwrap().platform, "yeswehack");
        assert_eq!(published.in_scope, vec!["*.example.com"]);
        assert_eq!(published.out_of_scope, vec!["admin.example.com"]);
        assert_eq!(
            intersect_rules(&["=app.example.com".to_string()], &published),
            vec!["=app.example.com"]
        );
    }

    #[test]
    fn scope_url_is_fixed_platform_host_and_handle_checked() {
        let program = ProgramRef {
            platform: "yeswehack".into(),
            handle: "acme".into(),
        };
        assert_eq!(
            program_scope_url(&program).as_deref(),
            Some("https://api.yeswehack.com/programs/acme")
        );
        let evil = ProgramRef {
            platform: "yeswehack".into(),
            handle: "../etc".into(),
        };
        assert!(program_scope_url(&evil).is_none());
        let unknown = ProgramRef {
            platform: "nowhere".into(),
            handle: "acme".into(),
        };
        assert!(program_scope_url(&unknown).is_none());
    }

    #[test]
    fn scope_cache_envelope_round_trips_and_refuses_corrupt() {
        let home =
            std::env::temp_dir().join(format!("alphacode-scope-cache-test-{}", std::process::id()));
        let program = ProgramRef {
            platform: "hackerone".into(),
            handle: "acme".into(),
        };
        let path = scope_cache_path_in(&home, &program);
        let document = CachedScopeDocument {
            platform: "hackerone".into(),
            handle: "acme".into(),
            etag: Some("\"v1\"".into()),
            fetched_at_unix: 42,
            source_url: "https://hackerone.com/programs/acme/structured_scopes.json".into(),
            body: r#"{"handle":"acme","in_scope":["*.example.com"]}"#.into(),
        };
        write_scope_cache_to(&path, &document).unwrap();
        let back = read_scope_cache_in(&path, &program).unwrap();
        assert_eq!(back.etag.as_deref(), Some("\"v1\""));
        let published = parse_published_scope(&back.body).unwrap();
        assert_eq!(published.in_scope, vec!["*.example.com"]);
        let corrupt = CachedScopeDocument {
            body: "{not json".into(),
            ..document
        };
        assert!(write_scope_cache_to(&path, &corrupt).is_err());
        // Good cache survives the refused write.
        assert!(read_scope_cache_in(&path, &program).is_some());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn program_directory_ingestion_scores_and_picks() {
        let entries = parse_program_directory(
            "hackerone",
            r#"{"data":[
                {"attributes":{"handle":"weak","offers_bounties":false}},
                {"attributes":{"handle":"strong","offers_bounties":true,
                    "average_time_to_first_program_response":7,
                    "structured_scopes":[{"asset_identifier":"*.example.com"}]}}
            ]}"#,
        )
        .unwrap();
        assert_eq!(entries.len(), 2);
        let strong = entries
            .iter()
            .find(|e| e.program.handle == "strong")
            .unwrap();
        let weak = entries.iter().find(|e| e.program.handle == "weak").unwrap();
        assert!(strong.score > weak.score);
        let ywh = parse_program_directory(
            "yeswehack",
            r#"{"programs":[{"slug":"acme","bounty":true,"scopes":[{"scope":"*.example.com"}]}]}"#,
        )
        .unwrap();
        assert_eq!(ywh[0].program.handle, "acme");
        assert!(parse_program_directory("hackerone", "{bad").is_err());
    }

    #[test]
    fn sector_prior_orders_incident_dense_programs_without_outranking_paid() {
        use crate::alphacode_security_core::ai_surface::Sector;
        let base = score_program(true, 5, false, false, None, false);
        assert_eq!(
            score_program_with_sector(true, 5, false, false, None, false, Sector::Unknown),
            base
        );
        assert!(
            score_program_with_sector(true, 5, false, false, None, false, Sector::AiPlatform)
                > score_program_with_sector(true, 5, false, false, None, false, Sector::Technology)
        );
        // Directory ingestion applies the prior from metadata.
        let entries = parse_program_directory(
            "hackerone",
            r#"{"data":[
                {"attributes":{"handle":"acme","offers_bounties":true}},
                {"attributes":{"handle":"acme-ai","name":"LLM inference platform","offers_bounties":true}}
            ]}"#,
        )
        .unwrap();
        let plain = entries.iter().find(|e| e.program.handle == "acme").unwrap();
        let ai = entries
            .iter()
            .find(|e| e.program.handle == "acme-ai")
            .unwrap();
        assert!(ai.score > plain.score);
    }
}
