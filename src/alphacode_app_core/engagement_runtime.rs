//! One durable authority for the live agent's security investigations.
//! Tool execution remains behind Registry; this store never grants scope.
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::alphacode_security_core::{
    DedupCandidate, Deduplicator, HttpExchange, ProofObject, ResearchSession, ResourceLedger,
};

/// Transaction locks, striped by session id: one session's
/// reserve/observe/ensure transactions stay strictly serial (the
/// checkpoint, hunt-dir archives, ledger and handoff artifacts are
/// all per-session files), while different sessions — swarm workers
/// above all — no longer queue behind each other's whole-state
/// rewrites. 64 stripes keep same-stripe collisions between
/// unrelated sessions rare and need no per-session lock map to leak
/// or clear. Cross-session shared state audited before sharding:
/// the checkpoint cache, mirror/corpus/heartbeat/archive registries
/// are each mutex-guarded maps with short holds; compaction archives
/// live in the per-session hunt directory; the one genuinely shared
/// file is the cwd `findings.md` mirror when sessions share a
/// working directory, which keeps its own path-striped lock in
/// `mirror_findings_with_exported_ledger` so the read-merge-write
/// stays atomic in-process exactly as the old global lock made it.
/// A closure passed to `update` that re-enters `update` for the
/// *same* session deadlocked under the global lock and still does;
/// re-entering for a different session now proceeds unless the two
/// ids share a stripe.
const TRANSACTION_STRIPES: usize = 64;
static TRANSACTION_LOCKS: LazyLock<[Mutex<()>; TRANSACTION_STRIPES]> =
    LazyLock::new(|| std::array::from_fn(|_| Mutex::new(())));
static MIRROR_LOCKS: LazyLock<[Mutex<()>; TRANSACTION_STRIPES]> =
    LazyLock::new(|| std::array::from_fn(|_| Mutex::new(())));

/// Deterministic FNV-1a stripe index. `DefaultHasher` must not be
/// used here: its keys are randomized, so the same session would
/// land on different stripes across calls and lose serialization.
fn stripe_index(bytes: &[u8]) -> usize {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (hash % TRANSACTION_STRIPES as u64) as usize
}

fn transaction_lock(session: &str) -> &'static Mutex<()> {
    &TRANSACTION_LOCKS[stripe_index(session.as_bytes())]
}

fn lock_transaction(session: &str) -> Result<std::sync::MutexGuard<'static, ()>> {
    transaction_lock(session)
        .lock()
        .map_err(|_| anyhow::anyhow!("engagement transaction poisoned"))
}

/// Lock for one cwd `findings.md` mirror file, striped by path so
/// sessions sharing a working directory serialize their mirror
/// read-merge-write while unrelated directories proceed in
/// parallel. The path is hashed as registered; the same directory
/// reached through a different relative spelling can land on a
/// different stripe, where the mirror's snapshot re-check (abort if
/// the file changed during composition) remains the guard, as it
/// already was against external editors.
fn mirror_lock(path: &std::path::Path) -> &'static Mutex<()> {
    &MIRROR_LOCKS[stripe_index(path.to_string_lossy().as_bytes())]
}

// ---------------------------------------------------------------------------
// Process-local registries (deliberately not persisted state fields).
//
// Working directory, ledger-only mode, and exact secret values are
// session wiring, not hunt evidence. Persisting them would (a) break
// every `EngagementRuntime` struct literal across the tree and
// (b) for secret values, write a second plaintext copy into the
// checkpoint. They are re-registered each turn by the prompt/tool
// layer that owns them; a restart re-registers before the next tool
// call, which is the only moment they are consumed.
// ---------------------------------------------------------------------------

/// Backstop bound on every per-session registry below, matching
/// the heartbeat cap: a session-id leak upstream (server clients,
/// swarm workers) must not grow process memory — retained secret
/// values above all — for the life of the process. Eviction is
/// oldest-registered first (re-registration refreshes recency), so
/// the entry dropped is the one least likely to still be live;
/// `clear_session_registries` is the exact path on session close.
const MAX_SESSION_REGISTRY_ENTRIES: usize = 256;

/// One capped per-session registry: map plus registration order for
/// oldest-first eviction. The order queue is bounded by the same
/// cap, so the registry as a whole is O(cap).
struct SessionRegistry<V> {
    entries: BTreeMap<String, V>,
    order: std::collections::VecDeque<String>,
}

impl<V> SessionRegistry<V> {
    fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            order: std::collections::VecDeque::new(),
        }
    }

    fn get(&self, session: &str) -> Option<&V> {
        self.entries.get(session)
    }

    fn contains(&self, session: &str) -> bool {
        self.entries.contains_key(session)
    }

    fn remove(&mut self, session: &str) -> Option<V> {
        self.order.retain(|known| known != session);
        self.entries.remove(session)
    }

    fn touch(&mut self, session: &str) {
        self.order.retain(|known| known != session);
        self.order.push_back(session.to_string());
    }

    /// Evict the oldest-registered entry when at cap. Returns the
    /// evicted session so the caller can log the loss (for secret
    /// values the eviction opens a redaction gap and must be
    /// visible, never silent).
    fn evict_if_full(&mut self) -> Option<String> {
        if self.entries.len() < MAX_SESSION_REGISTRY_ENTRIES {
            return None;
        }
        let evicted = self.order.pop_front()?;
        self.entries.remove(&evicted);
        Some(evicted)
    }

    /// Insert or replace, refreshing recency. Returns the evicted
    /// session when the cap forced one out.
    fn insert(&mut self, session: &str, value: V) -> Option<String> {
        if self.entries.contains_key(session) {
            self.touch(session);
            self.entries.insert(session.to_string(), value);
            return None;
        }
        let evicted = self.evict_if_full();
        self.order.push_back(session.to_string());
        self.entries.insert(session.to_string(), value);
        evicted
    }
}

impl<V: Default> SessionRegistry<V> {
    /// Mutable entry, created (and recency-refreshed) on first use.
    /// Returns the entry plus any session the cap evicted.
    fn entry_or_default(&mut self, session: &str) -> (&mut V, Option<String>) {
        let evicted = if self.entries.contains_key(session) {
            self.touch(session);
            None
        } else {
            let evicted = self.evict_if_full();
            self.order.push_back(session.to_string());
            evicted
        };
        (
            self.entries.entry(session.to_string()).or_default(),
            evicted,
        )
    }
}

static SESSION_WORKING_DIRS: LazyLock<Mutex<SessionRegistry<PathBuf>>> =
    LazyLock::new(|| Mutex::new(SessionRegistry::new()));
static LEDGER_ONLY_SESSIONS: LazyLock<Mutex<SessionRegistry<()>>> =
    LazyLock::new(|| Mutex::new(SessionRegistry::new()));
static REGISTERED_SECRET_VALUES: LazyLock<Mutex<SessionRegistry<Vec<String>>>> =
    LazyLock::new(|| Mutex::new(SessionRegistry::new()));

fn warn_registry_eviction(registry: &str, evicted: Option<String>) {
    if let Some(evicted) = evicted {
        crate::logging::warn(&format!(
            "session registry {registry} at cap ({MAX_SESSION_REGISTRY_ENTRIES}); \
             evicted oldest session {evicted} — if it is still live it re-registers \
             on its next turn"
        ));
    }
}

/// Drop every process-local registry entry for one session:
/// working-dir binding, ledger-only flag, retained exact secret
/// values (plaintext, so this is the entry that matters most),
/// heartbeat claim, and the per-session caches. Call on true
/// session close / agent drop. Deliberately *not* wired to
/// `finalize_flush` or session switch inside this module: both are
/// resume-able, and the ledger-only flag is only re-registered on
/// the CTF prompt path when no engagement is active yet, so
/// clearing there would silently re-arm the hunt scaffold on
/// resume. The cap above bounds the leak until the close path
/// (outside this module) calls this.
pub fn clear_session_registries(session: &str) {
    if let Ok(mut dirs) = SESSION_WORKING_DIRS.lock() {
        dirs.remove(session);
    }
    if let Ok(mut sessions) = LEDGER_ONLY_SESSIONS.lock() {
        sessions.remove(session);
    }
    if let Ok(mut registry) = REGISTERED_SECRET_VALUES.lock() {
        registry.remove(session);
    }
    heartbeat_release(session);
    clear_session_caches(session);
}

/// Drop only the re-derivable per-session caches (mirror stamps,
/// corpus fingerprints, archive counts, no-drain memo, cached
/// checkpoint). Safe on any termination/resume boundary: the next
/// contact recomputes or re-parses, at most once.
fn clear_session_caches(session: &str) {
    if let Ok(mut stamps) = MIRROR_STAMPS.lock() {
        stamps.retain(|(known, _), _| known != session);
    }
    if let Ok(mut fingerprints) = CORPUS_FINGERPRINTS.lock() {
        fingerprints.remove(session);
    }
    if let Ok(mut counts) = ARCHIVE_COUNTS_CACHE.lock() {
        counts.remove(session);
    }
    if let Ok(mut memo) = NO_DRAIN_MEMO.lock() {
        memo.remove(session);
    }
    if let Ok(mut cache) = STATE_CACHE.lock() {
        cache.entries.retain(|(known, _), _| known != session);
    }
}

/// Bind a session to its working directory so the runtime can mirror
/// the findings ledger to `<working_dir>/findings.md` — the file
/// bench scorers and operators actually read. Without this binding
/// the mirror is skipped (never guessed from the server process cwd,
/// which is not the session's directory for remote/client sessions).
pub fn register_working_dir(session: &str, working_dir: &std::path::Path) {
    let evicted = SESSION_WORKING_DIRS
        .lock()
        .ok()
        .and_then(|mut dirs| dirs.insert(session, working_dir.to_path_buf()));
    warn_registry_eviction("working-dirs", evicted);
}

pub fn working_dir_for(session: &str) -> Option<PathBuf> {
    SESSION_WORKING_DIRS
        .lock()
        .ok()
        .and_then(|dirs| dirs.get(session).cloned())
}

/// Whether this session runs ledger-only (CTF-style): ledger,
/// recording, and gates exist, but no hunt scaffold/scope ceremony.
pub fn is_ledger_only(session: &str) -> bool {
    LEDGER_ONLY_SESSIONS
        .lock()
        .is_ok_and(|sessions| sessions.contains(session))
}

/// Cap on exact secret values held per session for write-time
/// redaction. Bounded so a header-rotation loop cannot grow process
/// memory (and every export's pattern list) without limit.
const MAX_REGISTERED_SECRET_VALUES_PER_SESSION: usize = 64;

/// Register one exact secret value (e.g. an operator/custom access
/// header value) for write-time redaction. Exact-value registration
/// is the only reliable rule for custom headers: their values match
/// no known secret pattern, which is how an operator access-header
/// value reached findings.md in plaintext. Values are held in
/// process memory only, never persisted or logged.
pub fn register_secret_value(session: &str, value: &str) {
    let value = value.trim();
    if value.len() < 4 {
        return;
    }
    let (dropped_at_cap, evicted) = {
        let Ok(mut registry) = REGISTERED_SECRET_VALUES.lock() else {
            return;
        };
        let (values, evicted) = registry.entry_or_default(session);
        let dropped = if values.iter().any(|existing| existing == value) {
            false
        } else if values.len() >= MAX_REGISTERED_SECRET_VALUES_PER_SESSION {
            true
        } else {
            values.push(value.to_string());
            false
        };
        (dropped, evicted)
    };
    if let Some(evicted) = evicted {
        // Evicting a live session's retained secrets opens an
        // exact-redaction gap for it; log the fact (never a value).
        crate::logging::warn(&format!(
            "secret-value registry at cap ({MAX_SESSION_REGISTRY_ENTRIES} sessions); \
             evicted oldest session {evicted} — its retained secret values will not \
             be exact-redacted until re-registered"
        ));
    }
    if dropped_at_cap {
        // Never drop silently: past the cap this value will NOT be
        // exact-redacted on export, which is exactly how a header
        // value reached findings.md in plaintext. Log the fact
        // (never the value) so the gap is visible.
        crate::logging::warn(&format!(
            "secret-value registry full for session {session} \
             ({MAX_REGISTERED_SECRET_VALUES_PER_SESSION} values); \
             a newly registered secret will not be exact-redacted on export"
        ));
    }
}

/// Register every credential-bearing/custom header value in a header
/// map. Standard non-credential headers (content-type, user-agent,
/// …) are skipped so redaction does not mangle ordinary prose.
pub fn register_header_values(session: &str, headers: &BTreeMap<String, String>) {
    for (name, value) in headers {
        if header_value_is_secret(name) {
            register_secret_value(session, value);
        }
    }
}

fn header_value_is_secret(name: &str) -> bool {
    !matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "content-type"
            | "accept"
            | "accept-language"
            | "accept-encoding"
            | "user-agent"
            | "host"
            | "referer"
            | "origin"
            | "connection"
            | "cache-control"
            | "content-length"
    )
}

/// Every exact secret value known for this state: registered values
/// plus the operator/custom header values already carried in state
/// (`session_headers`, guard identity headers, canary/refresh header
/// inputs). Derived at write time so no second persisted copy exists.
fn exact_secret_values(state: &EngagementRuntime) -> Vec<String> {
    let mut values: Vec<String> = Vec::new();
    let mut push = |name: &str, value: &str| {
        let value = value.trim();
        if value.len() >= 4
            && header_value_is_secret(name)
            && !values.iter().any(|existing| existing == value)
        {
            values.push(value.to_string());
        }
    };
    for headers in state.session_headers.values() {
        for (name, value) in headers {
            push(name, value);
        }
    }
    if let Some(guard) = &state.session_guard {
        for headers in guard.identity_headers.values() {
            for (name, value) in headers {
                push(name, value);
            }
        }
        let mut inputs = vec![&guard.canary.input];
        if let Some(refresh) = &guard.refresh {
            inputs.push(&refresh.input);
        }
        inputs.extend(guard.identity_refreshes.values().map(|call| &call.input));
        for input in inputs {
            match &input["headers"] {
                Value::Object(map) => {
                    for (name, value) in map {
                        if let Some(value) = value.as_str() {
                            push(name, value);
                        }
                    }
                }
                Value::Array(pairs) => {
                    for pair in pairs {
                        if let (Some(name), Some(value)) = (
                            pair.get(0).and_then(Value::as_str),
                            pair.get(1).and_then(Value::as_str),
                        ) {
                            push(name, value);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    // The operator brief itself is stored as the objective and
    // rendered into the ledger; a credential header declared there
    // (the bench access header) was never in session_headers or the
    // registry, so its exact value reached findings.md plaintext.
    // Harvest it from the objective at write time.
    for value in credential_header_values(&state.research.objective) {
        if !values.contains(&value) {
            values.push(value);
        }
    }
    if let Ok(registry) = REGISTERED_SECRET_VALUES.lock()
        && let Some(registered) = registry.get(&state.research.session_id)
    {
        for value in registered {
            if !values.contains(value) {
                values.push(value.clone());
            }
        }
    }
    values
}

static EXPORT_REDACTION_ENGINE: LazyLock<crate::secret_management::RedactionEngine> =
    LazyLock::new(|| {
        crate::secret_management::RedactionEngine::new(
            crate::secret_management::RedactionScope::Full,
        )
    });

/// Credential-bearing header names: a header whose name carries one
/// of these markers holds a secret value whatever its exact name is
/// (custom operator access headers match no known secret pattern).
fn header_name_is_credential(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    (lower.contains('-') || matches!(lower.as_str(), "authorization" | "cookie"))
        && [
            "key",
            "token",
            "auth",
            "secret",
            "password",
            "passwd",
            "cookie",
            "session",
            "credential",
            "access",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
}

/// Values of credential headers declared in `text`, in any of the
/// shapes briefs and agent reproductions use: `Name: value`,
/// `-H 'Name: value'`, `"Name": "value"`, `Name=value`. A value
/// must look like a token (no spaces, >=12 chars, digit or
/// separator present, or >=24 chars) so prose like "access:
/// granted" is never harvested. `Bearer`/`Basic` schemes harvest
/// the token after the scheme.
pub fn credential_header_values(text: &str) -> Vec<String> {
    let mut values: Vec<String> = Vec::new();
    for line in text.lines() {
        for (idx, ch) in line.char_indices() {
            if ch != ':' && ch != '=' {
                continue;
            }
            let name: String = line[..idx]
                .chars()
                .rev()
                .take_while(|c| {
                    c.is_ascii_alphanumeric() || *c == '-' || matches!(c, '"' | '\'' | '`' | ' ')
                })
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<String>()
                .trim_matches([' ', '\t', '"', '\'', '`'])
                .to_string();
            if name.len() < 3 || !header_name_is_credential(&name) {
                continue;
            }
            let rest = line[idx + 1..].trim_start_matches([' ', '\t', '"', '\'', '`']);
            let mut tokens = rest.split(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | '`' | ',' | ';' | ')' | ']')
            });
            let mut value = tokens.next().unwrap_or("");
            if value.eq_ignore_ascii_case("bearer") || value.eq_ignore_ascii_case("basic") {
                value = tokens.next().unwrap_or("");
            }
            let value = value.trim_end_matches(['.', ')']);
            let token_like = value.len() >= 12
                && value.chars().all(|c| {
                    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+' | '/' | '=')
                })
                && (value.len() >= 24
                    || value.chars().any(|c| c.is_ascii_digit())
                    || value.contains(['-', '_']));
            if token_like && !values.iter().any(|existing| existing == value) {
                values.push(value.to_string());
            }
        }
    }
    values
}

/// Redact credential-header values declared in `text` itself, plus
/// every bare copy of those values elsewhere in the text. This is
/// the rule that holds when the registry never learned the value:
/// the declaration shape is the evidence.
pub fn redact_credential_headers(text: &str) -> String {
    let mut out = text.to_string();
    for value in credential_header_values(text) {
        out = out.replace(&value, "[REDACTED_HEADER]");
    }
    out
}

/// Redact text bound for disk/report/export: pattern rules plus the
/// exact-value registry fed into `custom_patterns` (regex-escaped —
/// the values are literals, not patterns; `custom_patterns` was
/// previously never populated by any caller). The redaction result's
/// provenance (which would carry the escaped value) is discarded.
pub fn redact_for_export(state: &EngagementRuntime, text: &str) -> String {
    let context = crate::secret_management::RedactionContext {
        scope: crate::secret_management::RedactionScope::Full,
        session_id: Some(state.research.session_id.clone()),
        custom_patterns: exact_secret_values(state)
            .iter()
            .map(|value| regex::escape(value))
            .collect(),
        ..Default::default()
    };
    redact_credential_headers(&EXPORT_REDACTION_ENGINE.redact(text, context).redacted)
}

/// The ledger text as exported to disk: rendered, then redacted.
/// Audit/refresh comparators must compare against this, not the raw
/// render, or a correctly redacted ledger reads as drift.
pub fn render_exported_ledger(state: &EngagementRuntime) -> String {
    redact_for_export(state, &state.research.render_findings_ledger())
}

/// Finding counts for the closing summary. `confirmed` requires both
/// the confirmed/report stage *and* reportable recorded proof — a
/// stage label alone is not confirmation. `partial` is work in
/// flight (reproduction through program-check, plus confirmed-stage
/// findings whose proof does not yet verify).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FindingsCounts {
    pub confirmed: usize,
    pub candidate: usize,
    pub partial: usize,
    pub dead_end: usize,
    pub coverage_gaps: usize,
    pub unrecorded_network_calls: u64,
    pub indeterminate_calls: usize,
}

pub fn findings_counts(state: &EngagementRuntime) -> FindingsCounts {
    use crate::alphacode_security_core::finding::FindingStage;
    let mut counts = FindingsCounts {
        coverage_gaps: state.research.investigation.coverage_gaps().len(),
        unrecorded_network_calls: state.unrecorded_network_calls,
        indeterminate_calls: state.calls.values().filter(|r| !r.finished).count(),
        ..Default::default()
    };
    for finding in &state.research.findings {
        match finding.stage {
            FindingStage::ConfirmedFinding | FindingStage::Report => {
                if finding.is_reportable(&state.exchanges) {
                    counts.confirmed += 1;
                } else {
                    counts.partial += 1;
                }
            }
            FindingStage::Observation | FindingStage::Hypothesis | FindingStage::Candidate => {
                counts.candidate += 1;
            }
            FindingStage::Blocked | FindingStage::Rejected => counts.dead_end += 1,
            _ => counts.partial += 1,
        }
    }
    counts
}

/// Runtime closing-summary block: counts and gaps, computed from
/// state, never agent prose. Refreshed on every mirror write;
/// `reason` is set on finalize/termination paths.
pub fn closing_summary(state: &EngagementRuntime, reason: Option<&str>) -> String {
    let counts = findings_counts(state);
    let mut out = String::from(
        "## Closing summary (runtime)

",
    );
    match reason {
        Some(reason) => out.push_str(&format!(
            "Finalised: {reason}.

"
        )),
        None => out.push_str(
            "Snapshot refreshed on every recorded update and by heartbeat at least \
                 every 60s while the process lives; finalised on termination.\n\n",
        ),
    }
    out.push_str(&format!(
        "- Confirmed (reportable recorded proof): {}\n\
         - Candidates (not yet validated): {}\n\
         - Partial (in validation / proof not yet reportable): {}\n\
         - Blocked / rejected dead ends: {}\n\
         - Coverage gaps: {}\n\
         - Evidence-unrecorded network calls: {}\n\
         - Indeterminate (unfinished) tool calls: {}\n",
        counts.confirmed,
        counts.candidate,
        counts.partial,
        counts.dead_end,
        counts.coverage_gaps,
        counts.unrecorded_network_calls,
        counts.indeterminate_calls,
    ));
    // Operator posture, computed from state on every refresh: scope
    // installation, coverage planning, and the submission decision
    // are the three gates a reader must not have to infer. Each line
    // names the exact operator/agent action that clears it.
    match &state.policy {
        Some(policy) => out.push_str(&format!(
            "- Scope: installed ({}){}\n",
            policy.summary(),
            state
                .scope_grant
                .as_ref()
                .map(|grant| format!(", grant via {}", grant.source))
                .unwrap_or_default()
        )),
        None => out.push_str(
            "- Scope: NOT INSTALLED — findings are scope-unverified, never \
             scope-approved. Operator handoff with exact commands is at the top of \
             this section and in hunt/operator-scope-request.md.\n",
        ),
    }
    let coverage = crate::operator_handoff::coverage_posture(state);
    if coverage["planned"] == true {
        out.push_str(&format!(
            "- Coverage matrix: planned ({} surface(s) x {} class(es), {} cells, \
             {:.0}% exercised, {} gap(s))\n",
            coverage["surfaces"],
            coverage["classes"],
            coverage["cells"],
            coverage["exercised_fraction"].as_f64().unwrap_or(0.0) * 100.0,
            coverage["gaps"],
        ));
    } else {
        out.push_str(
            "- Coverage matrix: UNPLANNED — coverage is unknown, not complete. Plan \
             it with investigation action=coverage.\n",
        );
    }
    let decision = crate::operator_handoff::submission_decision(state);
    out.push_str(&format!(
        "- Operator submission decision: {} (submission report: \
         hunt/submission-report.md{})\n",
        decision["state"].as_str().unwrap_or("pending"),
        if decision["state"] == "pending" {
            "; watermarked DRAFT until the operator records a decision"
        } else {
            ""
        },
    ));
    // Named unrecorded calls, not a bare count: exactly which
    // network activity never reached the ledger (most recent 20;
    // the full window is in investigation status).
    for call in state.unrecorded_network.iter().rev().take(20) {
        out.push_str(&format!(
            "- Evidence unrecorded: {} {} at {} (receipt {}) — {}\n",
            call.tool,
            call.target.as_deref().unwrap_or("(destination unknown)"),
            call.at,
            call.call_id,
            call.reason
        ));
    }
    if state.unrecorded_network_calls as usize > state.unrecorded_network.len() {
        out.push_str(&format!(
            "- Evidence unrecorded list is a recent window: {} of {} total calls named.\n",
            state.unrecorded_network.len(),
            state.unrecorded_network_calls
        ));
    }
    for entry in reassessment_queue(state) {
        out.push_str(&format!(
            "- Pending reassessment: {} ({}) triggers={} reopen when: {}\n",
            entry["lead_id"].as_str().unwrap_or("?"),
            entry["asset"].as_str().unwrap_or("?"),
            entry["triggers"],
            entry["reopen_condition"].as_str().unwrap_or("?"),
        ));
    }
    for streak in state.controls.converged_surfaces() {
        out.push_str(&format!(
            "- Probe loop converged (parked, not a finding): {} — {} attempts, \
             last {} returned no new evidence. Reopen when: {}\n",
            streak.surface, streak.attempts, streak.no_new_evidence_streak, streak.reopen_condition
        ));
    }
    out
}

const RUNTIME_SECTION_START: &str = "<!-- alphacode:runtime-findings:start -->";
const RUNTIME_SECTION_END: &str = "<!-- alphacode:runtime-findings:end -->";

/// Split existing findings.md into the agent-authored parts around
/// the runtime section: `(before, after)`. With no markers the
/// whole file is agent-authored: `(existing, "")`.
fn split_agent_sections(existing: &str) -> (&str, &str) {
    if let (Some(start), Some(end)) = (
        existing.find(RUNTIME_SECTION_START),
        existing.find(RUNTIME_SECTION_END),
    ) && end > start
    {
        return (
            &existing[..start],
            &existing[end + RUNTIME_SECTION_END.len()..],
        );
    }
    (existing, "")
}

/// Audit one agent-authored findings section: annotate every flag
/// with no recorded provenance UNPROVEN (invented and placeholder
/// flags alike), clear the annotation from flags since proven, and
/// redact registered/declared credential values. This mirror-time
/// sweep is what makes provenance hold on *every* write path —
/// write/edit tools, bash heredocs, swarm workers — none of which
/// pass a dispatch guard for findings content. The claim checker
/// alone only saw the final chat report, and only after two failed
/// corrections, so agent findings shipped unaudited.
fn sweep_agent_section(state: &EngagementRuntime, agent: &str) -> String {
    let corpus = flag_corpus(state);
    let mut out = crate::alphacode_security_core::proof::annotate_unproven_flags(agent, &corpus);
    // A flag annotated before its capture was recorded must not stay
    // branded UNPROVEN once provenance exists.
    for claim in crate::alphacode_security_core::proof::audit_flag_claims(agent, &corpus) {
        if claim.provenance.is_proven() {
            out = out.replace(
                &format!(
                    "{} [UNPROVEN \u{2014} not in any recorded response]",
                    claim.flag
                ),
                &claim.flag,
            );
        }
    }
    // Exact/declared credential values only — not the pattern
    // engine, whose Full scope would mangle the evidence excerpts
    // (cards, SSNs) that are the finding's proof.
    let mut secrets = exact_secret_values(state);
    secrets.sort_by_key(|value| std::cmp::Reverse(value.len()));
    for value in &secrets {
        out = out.replace(value.as_str(), "[REDACTED_CUSTOM]");
    }
    redact_credential_headers(&out)
}

/// Whether the agent-authored parts of `existing` already pass the
/// sweep unchanged. A bare unproven flag or a credential value in
/// agent prose means the mirror is NOT current, however fresh the
/// runtime section is — the old check looked only at the runtime
/// section and exact secrets, so an unchanged-ledger flush after an
/// agent write early-returned and the sweep never ran.
fn agent_sections_clean(state: &EngagementRuntime, existing: &str) -> bool {
    let (before, after) = split_agent_sections(existing);
    sweep_agent_section(state, before) == before && sweep_agent_section(state, after) == after
}

/// Merge the runtime-managed section into existing findings.md
/// content. Choice, deliberately: a clearly delimited section that
/// the runtime owns and refreshes in place, preserving everything
/// the agent authored outside the markers except the provenance/
/// redaction sweep. Clobbering
/// the whole file would destroy agent notes; append-only would let
/// stale counts accumulate and freeze (the measured 46-minute stale
/// findings.md). With no markers present the section is appended.
fn merge_runtime_section(existing: &str, section: &str) -> String {
    if let (Some(start), Some(end)) = (
        existing.find(RUNTIME_SECTION_START),
        existing.find(RUNTIME_SECTION_END),
    ) && end > start
    {
        let tail = &existing[end + RUNTIME_SECTION_END.len()..];
        return format!("{}{section}{tail}", &existing[..start]);
    }
    if existing.trim().is_empty() {
        return format!("{section}\n");
    }
    let separator = if existing.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    format!("{existing}{separator}{section}\n")
}

/// The delimited runtime section mirrored into cwd findings.md:
/// header, redacted ledger, closing summary. Takes the already
/// rendered+redacted ledger so a flush renders it once and shares
/// it between the hunt-dir ledger and this mirror.
fn runtime_findings_section(
    state: &EngagementRuntime,
    reason: Option<&str>,
    exported_ledger: &str,
) -> String {
    // The operator handoff leads the section when scope is missing:
    // a reader opening findings.md sees the exact install commands
    // before any finding, and every finding below is labelled
    // scope-unverified until the operator acts.
    let handoff = crate::operator_handoff::scope_request_markdown(state, &[], &[], None, None)
        .map(|markdown| format!("{}\n", redact_for_export(state, &markdown)))
        .unwrap_or_default();
    format!(
        "{RUNTIME_SECTION_START}\n\
         <!-- Runtime-managed: refreshed from the engagement ledger on every recorded update.          Agent-authored content outside these markers is preserved. -->\n\n\
         {handoff}{}\n{}\n{RUNTIME_SECTION_END}",
        exported_ledger.trim_end(),
        redact_for_export(state, &closing_summary(state, reason)),
    )
}

/// Atomically replace a text file: write a temp file in the same
/// directory, then rename over the destination, so a kill mid-write
/// leaves either the complete old file or the complete new one —
/// never a truncated mix. No fsync: callers are mirrors/annotations
/// of durable state elsewhere, not the source of truth, and the
/// existing atomic writers are wrong for a working directory
/// (`write_private_atomic` fsyncs and tightens the parent directory
/// to owner-only; storage's staged writer is JSON-only in its fast
/// form and leaves a `.bak` in its durable form). An existing
/// file's permissions are carried over on Unix; a symlinked
/// destination is followed to its target, as a plain write would.
pub(crate) fn write_text_atomic(path: &std::path::Path, content: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let target = if path
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.file_type().is_symlink())
    {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    } else {
        path.to_path_buf()
    };
    let parent = target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    if let Ok(metadata) = std::fs::metadata(&target) {
        let _ = std::fs::set_permissions(temporary.path(), metadata.permissions());
    }
    temporary.write_all(content.as_bytes())?;
    temporary.persist(&target).map_err(|error| error.error)?;
    Ok(())
}

/// Last verified mirror verdict for one session's findings.md,
/// keyed by the file's stamp (see [`FileStamp`]) and the exact-secret
/// set it was checked against. Lets an unchanged flush skip
/// re-reading and re-scanning the whole file for every secret on
/// every tool call. A same-length in-place edit inside one mtime
/// tick can still evade the stamp (a rename-replace cannot: the file
/// identity moves); the next ledger change or secret registration
/// re-checks anyway, and the mirror itself still read-compares
/// before writing.
#[derive(Clone, PartialEq)]
struct MirrorStamp {
    file: FileStamp,
    secrets_fingerprint: String,
    corpus_fingerprint: String,
    current: bool,
}

static MIRROR_STAMPS: LazyLock<Mutex<BTreeMap<(String, PathBuf), MirrorStamp>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

/// Length + mtime (nanoseconds since the epoch) + file identity of
/// a file, or `None` when it does not exist / cannot be stat'ed.
/// The cheap "did anything change" check for heartbeat ticks and
/// small sidecar caches: one stat instead of a read+render+scan
/// (on Windows one open+query, still no read of the contents).
/// Checkpoint writes publish by renaming a fresh temp file, so
/// every write — ours or another process's — lands on a new file
/// identity (Unix device+inode; Windows volume serial + file index,
/// the `GetFileInformationByHandle` pair) and a stamp match cannot
/// be a same-length/same-mtime-tick rewrite. That matters most on
/// Windows, where mtime granularity made same-length rewrites
/// inside one tick stamp-identical and the checkpoint cache served
/// stale state. (Identity reuse after the old file is unlinked
/// remains theoretically possible; it would also need the same
/// length and nanosecond mtime, and the staged writer's `.bak`
/// hard link keeps the replaced file alive across the rename.)
#[derive(Clone, Debug, PartialEq)]
struct FileStamp {
    len: u64,
    modified_nanos: Option<u128>,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(windows)]
    volume_serial: u32,
    #[cfg(windows)]
    file_index: u64,
}

fn modified_nanos(metadata: &std::fs::Metadata) -> Option<u128> {
    metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
}

#[cfg(not(windows))]
fn file_stamp(path: &std::path::Path) -> Option<FileStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    let (device, inode) = {
        use std::os::unix::fs::MetadataExt as _;
        (metadata.dev(), metadata.ino())
    };
    Some(FileStamp {
        len: metadata.len(),
        modified_nanos: modified_nanos(&metadata),
        #[cfg(unix)]
        device,
        #[cfg(unix)]
        inode,
    })
}

#[cfg(windows)]
fn file_stamp(path: &std::path::Path) -> Option<FileStamp> {
    // Open first and take length, mtime and identity from the one
    // handle, so the stamp always describes a single file object
    // even if the path is rename-replaced concurrently. The std
    // open shares read/write/delete, so holding it for the query
    // does not block a concurrent staged rename over the path.
    let file = std::fs::File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    let (volume_serial, file_index) = windows_file_identity(&file)?;
    Some(FileStamp {
        len: metadata.len(),
        modified_nanos: modified_nanos(&metadata),
        volume_serial,
        file_index,
    })
}

/// (volume serial, file index) for an open file: the Windows pair
/// that identifies one file object on one volume, equivalent to
/// Unix device+inode. Declared directly, like the other small
/// Win32 queries in this tree, instead of widening the windows-sys
/// feature set for one call.
#[cfg(windows)]
fn windows_file_identity(file: &std::fs::File) -> Option<(u32, u64)> {
    use std::os::windows::io::AsRawHandle as _;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    // BY_HANDLE_FILE_INFORMATION layout (Win32 ABI, stable).
    #[repr(C)]
    #[allow(dead_code)]
    struct ByHandleFileInformation {
        file_attributes: u32,
        creation_time: FileTime,
        last_access_time: FileTime,
        last_write_time: FileTime,
        volume_serial_number: u32,
        file_size_high: u32,
        file_size_low: u32,
        number_of_links: u32,
        file_index_high: u32,
        file_index_low: u32,
    }

    unsafe extern "system" {
        fn GetFileInformationByHandle(
            handle: *mut std::ffi::c_void,
            information: *mut ByHandleFileInformation,
        ) -> i32;
    }

    let mut information = std::mem::MaybeUninit::<ByHandleFileInformation>::uninit();
    // SAFETY: the handle is a live file owned by `file` for the whole
    // call, and `information` is a valid out-pointer of the exact
    // documented size; the contents are only read on a nonzero return.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), information.as_mut_ptr()) };
    if ok == 0 {
        return None;
    }
    // SAFETY: the call succeeded, so the struct is fully initialized.
    let information = unsafe { information.assume_init() };
    Some((
        information.volume_serial_number,
        (u64::from(information.file_index_high) << 32) | u64::from(information.file_index_low),
    ))
}

fn secrets_fingerprint(values: &[String]) -> String {
    let mut hasher = Sha256::new();
    for value in values {
        hasher.update(value.as_bytes());
        hasher.update([0u8]);
    }
    hex::encode(hasher.finalize())
}

fn mirror_stamp_for(
    path: &std::path::Path,
    state: &EngagementRuntime,
    content: &str,
    fold: &mut CachedMirrorFold,
) -> Option<MirrorStamp> {
    let file = file_stamp(path)?;
    // The stamp must describe the bytes the verdict was computed
    // from; if the file changed under us, record nothing.
    if file.len != content.len() as u64 {
        return None;
    }
    let secrets = exact_secret_values(state);
    let (corpus_fingerprint, secrets_fingerprint) = fold.fingerprints(state, Some(&secrets));
    Some(MirrorStamp {
        file,
        secrets_fingerprint,
        corpus_fingerprint,
        current: content.contains(RUNTIME_SECTION_START)
            && content.contains(RUNTIME_SECTION_END)
            && !secrets.iter().any(|value| content.contains(value.as_str()))
            && agent_sections_clean(state, content),
    })
}

/// Fingerprint of the proven-flag corpus: when a capture lands, a
/// previously correct UNPROVEN annotation becomes stale, so the
/// stamp must miss and the sweep re-run even if the file is
/// untouched.
///
/// Cached per session behind a content key. The uncached scan
/// walks up to ~4 MB of exchange bodies (500 retained × 8 KB),
/// extracts flag tokens from every text, and ran on every flush —
/// in the stamp check itself, so the stamp could never save it,
/// and again when recording the stamp. The key folds the corpus
/// *content* (body, header-value and synthetic-note bytes, chunked
/// eight at a time) plus counts, archived-drain count, URLs,
/// statuses and proof keys: a same-length in-place mutation moves
/// the key exactly like an append or drain does, so a stale
/// UNPROVEN annotation can never survive a corpus edit the length
/// fold would have missed. The fingerprint value itself is
/// unchanged; only the cache key is content-true.
#[derive(Clone, Debug, PartialEq)]
struct CorpusKey {
    exchanges: usize,
    archived_exchanges: u64,
    proofs: usize,
    findings: usize,
    corpus_bytes: u64,
    fold: u64,
}

static CORPUS_FINGERPRINTS: LazyLock<Mutex<BTreeMap<String, (CorpusKey, String)>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

fn corpus_mix(fold: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *fold ^= u64::from(*byte);
        *fold = fold.wrapping_mul(0x0000_0100_0000_01b3);
    }
    *fold ^= 0xff;
    *fold = fold.wrapping_mul(0x0000_0100_0000_01b3);
}

/// Fold corpus text content: length first (so chunk boundaries can
/// never alias a shorter text), then the bytes in 8-byte chunks —
/// one FNV step per byte is the metadata path; content at corpus
/// scale takes the chunked path and still moves on any same-length
/// edit.
fn corpus_mix_content(fold: &mut u64, bytes: &[u8]) {
    corpus_mix(fold, &bytes.len().to_le_bytes());
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        // `chunks_exact(8)` yields only 8-byte slices; the match keeps
        // the conversion panic-free (the crate denies `expect`
        // outside tests).
        if let Ok(bytes) = <[u8; 8]>::try_from(chunk) {
            *fold ^= u64::from_le_bytes(bytes);
        }
        *fold = fold.wrapping_mul(0x0000_0100_0000_01b3);
    }
    if !chunks.remainder().is_empty() {
        corpus_mix(fold, chunks.remainder());
    }
    *fold ^= 0xff;
    *fold = fold.wrapping_mul(0x0000_0100_0000_01b3);
}

fn corpus_key(state: &EngagementRuntime) -> CorpusKey {
    let mut fold: u64 = 0xcbf2_9ce4_8422_2325;
    let mut corpus_bytes: u64 = 0;
    let mix_exchange = |exchange: &HttpExchange, fold: &mut u64, corpus_bytes: &mut u64| {
        corpus_mix(fold, exchange.url.as_bytes());
        corpus_mix(fold, &exchange.status.to_le_bytes());
        if let Some(body) = &exchange.response_body {
            *corpus_bytes = corpus_bytes.saturating_add(body.len() as u64);
            corpus_mix_content(fold, body.as_bytes());
        }
        for (_, value) in &exchange.response_headers {
            *corpus_bytes = corpus_bytes.saturating_add(value.len() as u64);
            corpus_mix_content(fold, value.as_bytes());
        }
    };
    for exchange in &state.exchanges {
        mix_exchange(exchange, &mut fold, &mut corpus_bytes);
    }
    for (key, proof) in &state.proofs {
        corpus_mix(&mut fold, key.as_bytes());
        if let Some(exchange) = &proof.test_exchange {
            mix_exchange(exchange, &mut fold, &mut corpus_bytes);
        }
    }
    for finding in &state.research.findings {
        if finding.tags.iter().any(|tag| tag == "synthetic_receipt") {
            corpus_mix(&mut fold, finding.id.as_bytes());
            for note in &finding.notes {
                corpus_bytes = corpus_bytes.saturating_add(note.len() as u64);
                corpus_mix_content(&mut fold, note.as_bytes());
            }
        }
    }
    CorpusKey {
        exchanges: state.exchanges.len(),
        archived_exchanges: state.archived_exchanges,
        proofs: state.proofs.len(),
        findings: state.research.findings.len(),
        corpus_bytes,
        fold,
    }
}

#[cfg(test)]
fn corpus_fingerprint(state: &EngagementRuntime) -> String {
    corpus_fingerprint_with_key(state, &corpus_key(state))
}

fn corpus_fingerprint_with_key(state: &EngagementRuntime, key: &CorpusKey) -> String {
    let key = key.clone();
    if let Ok(cache) = CORPUS_FINGERPRINTS.lock()
        && let Some((cached_key, fingerprint)) = cache.get(&state.research.session_id)
        && *cached_key == key
    {
        return fingerprint.clone();
    }
    let fingerprint = corpus_fingerprint_uncached(state);
    if let Ok(mut cache) = CORPUS_FINGERPRINTS.lock() {
        if cache.len() >= 256 {
            cache.clear();
        }
        cache.insert(
            state.research.session_id.clone(),
            (key, fingerprint.clone()),
        );
    }
    fingerprint
}

fn corpus_fingerprint_uncached(state: &EngagementRuntime) -> String {
    let mut hasher = Sha256::new();
    for text in flag_corpus(state) {
        for flag in crate::alphacode_security_core::flag_provenance::extract_flag_tokens(text) {
            hasher.update(flag.as_bytes());
            hasher.update([0u8]);
        }
    }
    hex::encode(hasher.finalize())
}

/// Cheap corpus shape: the counts and byte total already carried
/// by [`CorpusKey`], recomputed from lengths only — O(entries)
/// metadata, no content scan. Shape equality is the reuse test for
/// the fold cache below.
fn corpus_shape_matches(key: &CorpusKey, state: &EngagementRuntime) -> bool {
    if key.exchanges != state.exchanges.len()
        || key.archived_exchanges != state.archived_exchanges
        || key.proofs != state.proofs.len()
        || key.findings != state.research.findings.len()
    {
        return false;
    }
    let exchange_bytes = |exchange: &HttpExchange| {
        let mut bytes = exchange
            .response_body
            .as_ref()
            .map_or(0, |body| body.len() as u64);
        for (_, value) in &exchange.response_headers {
            bytes = bytes.saturating_add(value.len() as u64);
        }
        bytes
    };
    let mut corpus_bytes: u64 = 0;
    for exchange in &state.exchanges {
        corpus_bytes = corpus_bytes.saturating_add(exchange_bytes(exchange));
    }
    for proof in state.proofs.values() {
        if let Some(exchange) = &proof.test_exchange {
            corpus_bytes = corpus_bytes.saturating_add(exchange_bytes(exchange));
        }
    }
    for finding in &state.research.findings {
        if finding.tags.iter().any(|tag| tag == "synthetic_receipt") {
            for note in &finding.notes {
                corpus_bytes = corpus_bytes.saturating_add(note.len() as u64);
            }
        }
    }
    key.corpus_bytes == corpus_bytes
}

/// Fingerprint of the session's *registered* secret values only
/// (at most 64 short strings): the cheap invalidation test for the
/// cached secret-values fingerprint, since registration can happen
/// between transactions without touching state.
fn registered_secrets_fingerprint(session: &str) -> String {
    REGISTERED_SECRET_VALUES
        .lock()
        .ok()
        .and_then(|registry| {
            registry
                .get(session)
                .map(|values| secrets_fingerprint(values))
        })
        .unwrap_or_else(|| secrets_fingerprint(&[]))
}

/// Cached mirror fold for one engagement: the corpus key +
/// fingerprint and the exact-secret-values fingerprint, carried in
/// [`CachedEngagement`] across transactions so an unchanged flush
/// does not refold up to ~5 MiB of exchange bodies (twice per tool
/// call before: reserve flush + observe flush, plus again when
/// recording the stamp).
///
/// Invalidation, by mutation class:
/// - Evidence shape change (exchange/finding/proof append, drain
///   to archive): detected by [`corpus_shape_matches`] on every
///   use; generation bumps and the fold recomputes. This covers
///   the audited reserve/observe/compact paths, whose corpus
///   mutations are append/drain only — neither edits a retained
///   body, proof exchange, or synthetic note in place, and neither
///   touches the secret-bearing fields (`session_headers`, guard,
///   objective).
/// - Opaque mutation (any other `update` closure, which could
///   edit evidence same-length in place): `update` invalidates
///   unconditionally, generation bumps, next flush recomputes.
///   The same-length guard the content fold exists for is
///   therefore preserved on every path that can perform such an
///   edit.
/// - Secret registration between transactions: detected by the
///   registered-values fingerprint on every use; only the secret
///   half recomputes.
#[derive(Clone)]
struct CachedMirrorFold {
    /// Invalidation witness: bumps on every evidence-shape change
    /// and opaque invalidation. Read by tests; kept in production
    /// so a fold's provenance is inspectable in a debugger/log.
    #[allow(dead_code)]
    generation: u64,
    corpus: Option<(CorpusKey, String)>,
    secrets_fingerprint: Option<String>,
    registered_fingerprint: String,
}

impl CachedMirrorFold {
    fn new() -> Self {
        Self {
            generation: 0,
            corpus: None,
            secrets_fingerprint: None,
            registered_fingerprint: String::new(),
        }
    }

    /// Opaque-mutation invalidation: drop both halves, bump the
    /// generation so a stale fold can never be mistaken for the
    /// current evidence.
    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.corpus = None;
        self.secrets_fingerprint = None;
    }

    /// `(corpus_fingerprint, secrets_fingerprint)` for `state`,
    /// recomputing only the half whose invalidation test failed.
    /// `secrets` lets a caller that already derived the exact list
    /// (stamp recording scans content with it) avoid deriving it
    /// twice.
    fn fingerprints(
        &mut self,
        state: &EngagementRuntime,
        secrets: Option<&[String]>,
    ) -> (String, String) {
        let registered = registered_secrets_fingerprint(&state.research.session_id);
        if registered != self.registered_fingerprint {
            self.registered_fingerprint = registered;
            self.secrets_fingerprint = None;
        }
        let shape_stale = self
            .corpus
            .as_ref()
            .is_some_and(|(key, _)| !corpus_shape_matches(key, state));
        if shape_stale {
            self.generation = self.generation.wrapping_add(1);
            self.corpus = None;
        }
        if self.corpus.is_none() {
            let key = corpus_key(state);
            let fingerprint = corpus_fingerprint_with_key(state, &key);
            self.corpus = Some((key, fingerprint));
        }
        if self.secrets_fingerprint.is_none() {
            self.secrets_fingerprint = Some(match secrets {
                Some(values) => secrets_fingerprint(values),
                None => secrets_fingerprint(&exact_secret_values(state)),
            });
        }
        // Both halves were just ensured present above; the
        // fallbacks keep this panic-free without `expect`.
        (
            self.corpus
                .as_ref()
                .map(|(_, fingerprint)| fingerprint.clone())
                .unwrap_or_default(),
            self.secrets_fingerprint.clone().unwrap_or_default(),
        )
    }
}

fn record_mirror_stamp(
    session: &str,
    path: &std::path::Path,
    state: &EngagementRuntime,
    content: &str,
    fold: &mut CachedMirrorFold,
) {
    let Some(stamp) = mirror_stamp_for(path, state, content, fold) else {
        return;
    };
    if let Ok(mut stamps) = MIRROR_STAMPS.lock() {
        if stamps.len() >= 256 {
            stamps.clear();
        }
        stamps.insert((session.to_string(), path.to_path_buf()), stamp);
    }
}

/// Mirror the ledger into `<working_dir>/findings.md`. Best-effort:
/// a failed mirror warns and never fails the transaction (the
/// durable state already stands), but it is attempted on every
/// flush so the scored file can never silently freeze again.
#[cfg(test)]
fn mirror_findings_to_working_dir(session: &str, state: &EngagementRuntime, reason: Option<&str>) {
    let mut fold = None;
    mirror_findings_with_exported_ledger(
        session,
        state,
        reason,
        &render_exported_ledger(state),
        &mut fold,
    );
}

/// Read findings.md for mirroring without ever treating an unreadable
/// file as empty. NotFound is a fresh file; UTF-16 (BOM or the NUL
/// pattern PowerShell redirection produces) is transcoded; invalid
/// UTF-8 and other I/O errors are returned so the caller aborts and
/// leaves the bytes untouched.
fn read_findings_mirror_source(path: &std::path::Path) -> Result<String, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(format!("could not read existing findings.md: {error}")),
    };
    decode_findings_bytes(&bytes)
}

fn decode_findings_bytes(bytes: &[u8]) -> Result<String, String> {
    // UTF-8 BOM: strip and decode the rest.
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8(rest.to_vec())
            .map_err(|_| "existing findings.md is not valid UTF-8".to_string());
    }
    // UTF-16 with BOM (PowerShell `>` / Out-File default).
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16(rest, true);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16(rest, false);
    }
    match std::str::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => Ok(text.to_string()),
        _ => {
            // BOM-less UTF-16: ASCII-heavy text has NULs on one side of
            // every pair. Only transcode when the pattern is unambiguous.
            if bytes.len() >= 4 && bytes.len().is_multiple_of(2) {
                let pairs = bytes.len() / 2;
                let le_nuls = bytes.iter().skip(1).step_by(2).filter(|b| **b == 0).count();
                let be_nuls = bytes.iter().step_by(2).filter(|b| **b == 0).count();
                if le_nuls * 2 > pairs && be_nuls == 0 {
                    return decode_utf16(bytes, true);
                }
                if be_nuls * 2 > pairs && le_nuls == 0 {
                    return decode_utf16(bytes, false);
                }
            }
            Err(
                "existing findings.md is not valid UTF-8/UTF-16; refusing to overwrite it"
                    .to_string(),
            )
        }
    }
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> Result<String, String> {
    if !bytes.len().is_multiple_of(2) {
        return Err("existing findings.md has truncated UTF-16 data".to_string());
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| {
            if little_endian {
                u16::from_le_bytes([pair[0], pair[1]])
            } else {
                u16::from_be_bytes([pair[0], pair[1]])
            }
        })
        .collect();
    String::from_utf16(&units).map_err(|_| "existing findings.md is not valid UTF-16".to_string())
}

fn mirror_findings_with_exported_ledger(
    session: &str,
    state: &EngagementRuntime,
    reason: Option<&str>,
    exported_ledger: &str,
    fold: &mut Option<CachedMirrorFold>,
) {
    let Some(working_dir) = working_dir_for(session) else {
        return;
    };
    if !working_dir.is_dir() {
        return; // Never recreate a deleted working directory.
    }
    let path = working_dir.join("findings.md");
    // Serialize the read-merge-write per mirror file: sessions
    // sharing a working directory (swarm workers in one checkout)
    // must not compose from the same snapshot and clobber each
    // other's runtime section now that transactions are striped
    // per session. Held only for the mirror, never across a
    // transaction lock acquisition, so no lock cycle exists.
    let _mirror_guard = mirror_lock(&path)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let fold = fold.get_or_insert_with(CachedMirrorFold::new);
    // A read error is NOT an empty file. The old
    // `read_to_string(...).unwrap_or_default()` treated an AV lock,
    // invalid UTF-8, or a UTF-16 findings.md as empty and overwrote it
    // with only the runtime section, destroying agent content while
    // reporting success. Only NotFound starts fresh; UTF-16 is decoded
    // (content preserved, rewritten as UTF-8); anything else aborts
    // the mirror with the file untouched.
    let existing = match read_findings_mirror_source(&path) {
        Ok(existing) => existing,
        Err(error) => {
            crate::logging::warn(&format!(
                "findings.md mirror aborted, existing file left untouched ({}): {error}",
                path.display()
            ));
            return;
        }
    };
    let (before, after) = split_agent_sections(&existing);
    let swept = format!(
        "{}{}{}",
        sweep_agent_section(state, before),
        &existing[before.len()..existing.len() - after.len()],
        sweep_agent_section(state, after),
    );
    let merged = merge_runtime_section(
        &swept,
        &runtime_findings_section(state, reason, exported_ledger),
    );
    if merged == existing {
        record_mirror_stamp(session, &path, state, &existing, fold);
        return;
    }
    // Snapshot re-check: if the agent (or another process) edited
    // findings.md while we composed the merge, writing now would
    // clobber that edit. Abort; the next flush re-reads and re-merges.
    match read_findings_mirror_source(&path) {
        Ok(current) if current == existing => {}
        Ok(_) => {
            crate::logging::warn(&format!(
                "findings.md mirror aborted, file changed during mirror ({}); will retry on next flush",
                path.display()
            ));
            return;
        }
        Err(error) => {
            crate::logging::warn(&format!(
                "findings.md mirror aborted, existing file left untouched ({}): {error}",
                path.display()
            ));
            return;
        }
    }
    match write_text_atomic(&path, &merged) {
        Ok(()) => record_mirror_stamp(session, &path, state, &merged, fold),
        Err(error) => crate::logging::warn(&format!(
            "findings.md mirror failed ({}): {error}",
            path.display()
        )),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CallReceipt {
    pub tool: String,
    pub finished: bool,
    pub failed: bool,
    pub sha256: Option<String>,
    pub elapsed_ms: u64,
    #[serde(default)]
    pub completed_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlannedCall {
    pub tool: String,
    pub input: Value,
}

fn default_hunt_budget() -> u64 {
    10800
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionGuard {
    pub provision: crate::alphacode_security_core::engagement::ProvisionRecord,
    pub canary: PlannedCall,
    pub expected_status: u16,
    pub body_contains: String,
    #[serde(default)]
    pub identity_pointer: String,
    #[serde(default)]
    pub totp: Option<crate::alphacode_security_core::totp::TotpRefresh>,
    #[serde(default)]
    pub identity_headers: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    pub identity_refreshes: BTreeMap<String, PlannedCall>,
    #[serde(default)]
    pub identity_totp: BTreeMap<String, crate::alphacode_security_core::totp::TotpRefresh>,
    #[serde(default)]
    pub refresh_token_pointer: Option<String>,
    #[serde(default)]
    pub refresh_token_header: Option<String>,
    #[serde(default)]
    pub refresh_token_prefix: String,
    pub refresh: Option<PlannedCall>,
    #[serde(default = "default_hunt_budget")]
    pub time_budget_seconds: u64,
    /// The preflight record for this hunt: listeners enumerated,
    /// base paths probed, and one canary auth validation, all before
    /// the first identity was minted. Absent on guards configured
    /// before the preflight gate existed; `configure_session` requires
    /// it for new hunts.
    #[serde(default)]
    pub preflight: Option<crate::alphacode_security_core::preflight::PreflightRecord>,
}
impl SessionGuard {
    pub fn for_session(&self, session: &str) -> Result<Self> {
        let identity = self
            .provision
            .identities
            .iter()
            .find(|identity| identity.session_reference == session)
            .ok_or_else(|| anyhow::anyhow!("request must use an owned named session"))?;
        let mut guard = self.clone();
        guard.canary.input["session"] = json!(session);
        if let Some(headers) = self.identity_headers.get(&identity.identity_id) {
            guard.canary.input["headers"] = serde_json::to_value(headers)?;
        }
        if let Some(refresh) = self.identity_refreshes.get(&identity.identity_id) {
            guard.refresh = Some(refresh.clone());
        }
        if let Some(refresh) = &mut guard.refresh {
            refresh.input["session"] = json!(session);
        }
        if let Some(totp) = self.identity_totp.get(&identity.identity_id) {
            guard.totp = Some(totp.clone());
        }
        Ok(guard)
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.time_budget_seconds > 0 && self.time_budget_seconds <= 86400,
            "hunt time budget must be 1..86400 seconds"
        );
        ensure!(
            self.provision.identities.len() == 2,
            "guarded harness requires exactly two owned fixture sessions"
        );
        ensure!(
            self.identity_pointer.starts_with('/'),
            "canary identity_pointer must identify the authenticated account in its JSON response"
        );
        ensure!(
            self.canary.input["session"]
                .as_str()
                .is_some_and(|session| self
                    .provision
                    .identities
                    .iter()
                    .any(|identity| identity.session_reference == session)),
            "canary must use one of the two owned named sessions"
        );
        ensure!(
            self.provision.validate(),
            "two distinct owned identities and passing fixture self-test required"
        );
        ensure!(
            self.canary.input["action"]
                .as_str()
                .is_none_or(|action| action == "request")
                && self.canary.tool == "httpflow"
                && matches!(
                    self.canary.input["method"].as_str().unwrap_or("GET"),
                    "GET" | "HEAD"
                ),
            "canary must be a read-only httpflow request"
        );
        ensure!(
            (200..300).contains(&self.expected_status) && !self.body_contains.trim().is_empty(),
            "canary requires a success status and discriminating response marker"
        );
        ensure!(
            self.refresh
                .as_ref()
                .is_none_or(|call| call.tool == "httpflow"),
            "refresh must use the scoped HTTP client"
        );
        // The preflight gate: when a record is attached it must be
        // complete — listeners enumerated, base paths probed, one
        // canary returning 2xx. An incomplete record fails here with
        // the missing steps named, so a hunt cannot start on a
        // half-run preflight. (Whether a record is required at all is
        // decided by `require_preflight`, called from
        // `configure_session` for new hunts.)
        if let Some(preflight) = &self.preflight {
            ensure!(
                preflight.is_complete(),
                "preflight incomplete: {}",
                preflight.missing_steps().join("; ")
            );
        }
        if let Some(pointer) = &self.refresh_token_pointer {
            ensure!(
                pointer.starts_with('/'),
                "refresh token pointer must be a JSON pointer"
            );
            ensure!(
                self.refresh.is_some() || !self.identity_refreshes.is_empty(),
                "token binding requires a refresh call"
            );
        }
        if let Some(totp) = &self.totp {
            totp.code(0).map_err(anyhow::Error::msg)?;
            ensure!(
                self.refresh
                    .as_ref()
                    .and_then(|call| call.input["body"].as_str())
                    .is_some_and(|body| body.contains("{{TOTP}}")),
                "TOTP requires a refresh body with a {{TOTP}} placeholder"
            );
        }
        if let Some(refresh) = &self.refresh {
            let url = refresh.input["url"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("refresh URL required"))?;
            let url = url::Url::parse(url)?;
            ensure!(
                !url.path()
                    .split('/')
                    .any(|part| ["setup", "rotate", "reset"]
                        .contains(&part.to_ascii_lowercase().as_str())),
                "one-shot setup/rotation/reset cannot be a refresh endpoint"
            );
        }
        Ok(())
    }

    /// The preflight gate for new hunts: a session guard may only be
    /// configured once the preflight procedure has run and completed.
    /// The measured failure was ~40 auth-transport probes and 8
    /// accidental identities minted against a listener that drops the
    /// `Authorization` header, while the working API listened
    /// elsewhere. The gate refuses the guard until listeners are
    /// enumerated, base paths probed, and one canary returns 2xx —
    /// the error names the missing steps so the agent can run them
    /// instead of guessing.
    pub fn require_preflight(&self) -> Result<()> {
        let Some(preflight) = &self.preflight else {
            return Err(anyhow::anyhow!(
                "preflight required before any identity is minted: no preflight record attached. \
                 Enumerate listeners, probe 2-3 candidate base paths, and validate auth with \
                 one canary request, then attach the record to the session guard."
            ));
        };
        ensure!(
            preflight.is_complete(),
            "preflight incomplete: {}",
            preflight.missing_steps().join("; ")
        );
        // Cross-checks the record alone did not make (deferred
        // preflight verification, pulled forward where it is cheap):
        // the procedure says probe 2-3 candidate base paths, and the
        // canary must validate against a listener that was actually
        // enumerated (or a base path actually probed) — a record
        // assembled against the wrong listener otherwise passes and
        // identities get minted into the void.
        let distinct_base_paths: std::collections::BTreeSet<&str> = preflight
            .base_paths
            .iter()
            .map(|probe| probe.url.trim())
            .collect();
        // With several listeners enumerated, one probed base path
        // cannot show the others were considered — that is exactly
        // the wrong-listener failure. A single enumerated listener
        // leaves no choice to get wrong.
        ensure!(
            preflight.listeners.len() < 2 || distinct_base_paths.len() >= 2,
            "preflight incomplete: {} listeners enumerated but only {} distinct base path(s)              probed; probe 2-3 candidate base paths before minting identities",
            preflight.listeners.len(),
            distinct_base_paths.len()
        );
        if let Some(canary) = &preflight.canary {
            let canary_origin = url::Url::parse(&canary.url).ok().and_then(|parsed| {
                parsed
                    .host_str()
                    .map(|host| (host.to_ascii_lowercase(), parsed.port_or_known_default()))
            });
            let listener_match = canary_origin.as_ref().is_some_and(|(host, port)| {
                preflight.listeners.iter().any(|listener| {
                    let address = listener.address.trim();
                    let (listener_host, listener_port) = match address.rsplit_once(':') {
                        Some((h, p)) => (h.trim_matches(['[', ']']), p.parse::<u16>().ok()),
                        None => (address, None),
                    };
                    listener_port == *port
                        && (listener_host == "0.0.0.0"
                            || listener_host == "::"
                            || listener_host.eq_ignore_ascii_case(host))
                }) || preflight.base_paths.iter().any(|probe| {
                    url::Url::parse(&probe.url).ok().is_some_and(|parsed| {
                        parsed
                            .host_str()
                            .is_some_and(|h| h.eq_ignore_ascii_case(host))
                            && parsed.port_or_known_default() == *port
                    })
                })
            });
            ensure!(
                listener_match,
                "preflight canary {} does not match any enumerated listener or probed base path; \
                 validate auth against the listener that actually answers",
                canary.url
            );
        }
        Ok(())
    }
}

/// A persisted adjudication verdict for one finding (R-9).
///
/// The decision path (`decide_hunt_finding`) computes these verdicts
/// but historically returned them only to the immediate caller, so the
/// run's metrics could never see them: the executor's scoreboard left
/// the false-positive and duplicate inputs untracked and the rates
/// absent. Recording the verdict at finalization makes the rates real.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredAdjudication {
    /// The adversarial review successfully disproved the finding.
    pub false_positive: bool,
    /// The finding was adjudicated a duplicate of this finding id.
    pub duplicate_of: Option<String>,
}

/// Adjudication counts for the metrics scoreboard, computed from the
/// stored verdicts and the findings' own duplicate status. Both counts
/// are `Some` whenever a runtime state was read — the store tracks
/// them, so a zero is a tracked zero, not an absence.
pub fn adjudication_counts(
    findings: &[crate::alphacode_security_core::Finding],
    adjudications: &BTreeMap<String, StoredAdjudication>,
) -> (Option<usize>, Option<usize>) {
    let mut false_positives = 0usize;
    let mut duplicate_ids = std::collections::BTreeSet::new();
    for (finding_id, verdict) in adjudications {
        if verdict.false_positive {
            false_positives += 1;
        }
        if verdict.duplicate_of.is_some() {
            duplicate_ids.insert(finding_id.clone());
        }
    }
    for finding in findings {
        if finding
            .duplicate_status
            .as_ref()
            .is_some_and(|status| status.is_duplicate)
        {
            duplicate_ids.insert(finding.id.clone());
        }
    }
    (Some(false_positives), Some(duplicate_ids.len()))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EngagementRuntime {
    pub version: u32,
    #[serde(default)]
    pub policy: Option<crate::alphacode_security_core::ScopePolicy>,
    pub research: ResearchSession,
    pub ledger: ResourceLedger,
    pub calls: BTreeMap<String, CallReceipt>,
    pub exchanges: Vec<HttpExchange>,
    pub plans: BTreeMap<String, PlannedCall>,
    #[serde(default)]
    pub in_flight: BTreeMap<String, String>,
    pub proofs: BTreeMap<String, ProofObject>,
    #[serde(skip)]
    pub dedup: Deduplicator,
    #[serde(default)]
    pub root_candidates: Vec<DedupCandidate>,
    /// Adjudication verdicts recorded at finding finalization (R-9),
    /// keyed by finding id. Persisted so the run's metrics can report
    /// real false-positive and duplicate rates.
    #[serde(default)]
    pub adjudications: BTreeMap<String, StoredAdjudication>,
    /// Retests are new observations, never inferred from a patch or timeout.
    pub retests: BTreeMap<String, String>,
    #[serde(default)]
    pub session_guard: Option<SessionGuard>,
    #[serde(default)]
    pub controls: crate::alphacode_security_core::control_ledger::ControlLedger,
    #[serde(default)]
    pub coverage: crate::alphacode_security_core::gap_audit::GapAudit,
    #[serde(default)]
    pub invalid_measurements: std::collections::BTreeSet<String>,
    #[serde(default)]
    pub phase_started_at: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(default)]
    pub dispatch_attempts: BTreeMap<String, u32>,
    #[serde(default)]
    pub bundles: crate::alphacode_security_core::js_mine::BundleInventory,
    #[serde(default)]
    pub dns: Vec<crate::alphacode_security_core::dns_watch::DnsObservation>,
    #[serde(default)]
    pub active_queue: std::collections::BTreeSet<String>,
    #[serde(default)]
    pub setup_intents: BTreeMap<String, String>,
    #[serde(default)]
    pub parked: BTreeMap<String, chrono::DateTime<chrono::Utc>>,
    #[serde(default)]
    pub session_headers: BTreeMap<String, BTreeMap<String, String>>,
    /// Who granted the installed scope policy, when an operator
    /// channel recorded it (audit P3). `None` with a policy present
    /// means the policy arrived by a path that recorded no grant
    /// (executor/restore); `None` with no policy means findings are
    /// recorded scope-unverified, never silently scope-approved.
    #[serde(default)]
    pub scope_grant: Option<crate::tool::scope::ScopeGrant>,
    /// Exchanges drained to `hunt/exchanges-archive.jsonl` by the
    /// retention bound (long-run: the state file is rewritten whole
    /// on every transaction, so an unbounded exchanges vec is O(n²)
    /// write amplification over a weeks-long hunt).
    #[serde(default)]
    pub archived_exchanges: u64,
    /// Finished receipts drained to `hunt/receipts-archive.jsonl`
    /// instead of hard-stopping the hunt at the receipt cap.
    #[serde(default)]
    pub archived_receipts: u64,
    /// Hashes of drained receipt ids, retained so replaying an
    /// archived call id is still refused after its receipt drained.
    #[serde(default)]
    pub archived_call_id_hashes: std::collections::BTreeSet<String>,
    /// Network calls whose evidence could not be recorded as an
    /// exchange (dynamic destination, interpreter code, scanner,
    /// browser eval fetch, failed direct-HTTP call). Counted so the
    /// evidence gap is visible in `summary` instead of silently
    /// darkening every gate that keys on exchanges (P4).
    #[serde(default)]
    pub unrecorded_network_calls: u64,
    /// The most recent unrecorded network calls, named (tool, host,
    /// time, reason) so the gap is auditable instead of a bare
    /// count. Bounded window; `unrecorded_network_calls` is the
    /// engagement total and may exceed this list's length.
    #[serde(default)]
    pub unrecorded_network: Vec<UnrecordedNetworkCall>,
    /// Why each parked hypothesis was deferred and what reopens it.
    /// `parked` (lead id -> parked-at) remains the queue-exclusion
    /// authority every existing consumer reads; this map is the
    /// reason/trigger record beside it. Entries may be absent for
    /// leads parked by older checkpoints or paths that only stamp
    /// the timestamp — summary synthesizes the reason from the
    /// lead's blocker/status then.
    #[serde(default)]
    pub parked_details: BTreeMap<String, ParkedHypothesis>,
    /// Mutating-request fingerprints already fired in this
    /// engagement (duplicate side-effect guard): fingerprint ->
    /// first/prior receipt reference. Warning-only by design (see
    /// `mutating_duplicate_warning`); bounded, oldest evicted.
    #[serde(default)]
    pub mutating_requests: BTreeMap<String, MutatingRequestRecord>,
    /// When an `oob` listener was first started in this engagement
    /// (observed through the tool layer). Blind-class leads blocked
    /// on "no listener" become reassessment candidates once this
    /// is set; the listener itself lives in the tool, not state.
    #[serde(default)]
    pub oob_listener_started_at: Option<String>,
    /// Most recent OOB callback hit observed via `oob` poll output.
    #[serde(default)]
    pub oob_last_hit_at: Option<String>,
    /// The operator's latest next-step decision, mirrored from
    /// `operator_decision.json` into state so status/rank surfaces
    /// actually consume it (P6: the file was write-only).
    #[serde(default)]
    pub last_operator_decision: Option<Value>,
}

/// One network call whose exchange never reached the ledger.
/// `target` is scheme://host/path only — query, fragment and
/// userinfo are stripped because they carry tokens; the call
/// receipt (tool, output hash, completion time) is the provenance
/// anchor, referenced by `call_id`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UnrecordedNetworkCall {
    pub call_id: String,
    pub tool: String,
    pub host: Option<String>,
    pub target: Option<String>,
    pub at: String,
    pub reason: String,
}

/// Deferral record for a parked hypothesis: why it is parked and
/// the condition that reopens it. Surfacing only — nothing here
/// auto-executes a probe when the trigger fires.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ParkedHypothesis {
    pub parked_at: String,
    pub reason: String,
    pub reopen_trigger: String,
}

/// Prior firing of one mutating-request fingerprint. Body is a
/// hash only (bodies carry credentials); path excludes the query
/// (the query is inside the fingerprint, never stored).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MutatingRequestRecord {
    pub method: String,
    pub host: String,
    pub path: String,
    pub body_sha256: String,
    pub first_call_id: String,
    pub last_call_id: String,
    pub first_at: String,
    pub last_at: String,
    pub count: u64,
}

/// Retained unrecorded-call detail rows. The counter is unbounded;
/// the named list is a recent window so state stays small on a
/// weeks-long hunt.
const MAX_UNRECORDED_NETWORK_DETAIL: usize = 200;
/// Retained mutating-request fingerprints; oldest evicted first.
const MAX_MUTATING_REQUEST_FINGERPRINTS: usize = 512;

pub fn path(session: &str) -> Result<PathBuf> {
    Ok(crate::storage::alphacode_dir()?
        .join("engagements")
        .join(format!(
            "{}.json",
            hex::encode(Sha256::digest(session.as_bytes()))
        )))
}

include!("engagement_journal.rs");

/// Combined snapshot+journal stamp: a journal append changes the
/// durable state without touching the snapshot file, so cache
/// validation must watch both.
#[derive(Clone, Debug, PartialEq)]
struct CheckpointStamp {
    snapshot: FileStamp,
    journal: Option<FileStamp>,
}

fn checkpoint_stamp(path: &std::path::Path) -> Option<CheckpointStamp> {
    Some(CheckpointStamp {
        snapshot: file_stamp(path)?,
        journal: file_stamp(&journal_path(path)),
    })
}

// ---------------------------------------------------------------------------
// In-memory checkpoint cache (the structural slice of the deferred
// journal redesign that needs no format change).
//
// Before: every `read` re-read and re-parsed the whole checkpoint
// and every `update` did the same before rewriting it whole —
// 5-7 full parses + 2-3 whole-file rewrites per tool call on a
// mature hunt (500 exchanges, 10k receipts, MB-scale state), all
// synchronous under the transaction lock. The writes stay:
// reserve-before-side-effect and observe-after are crash points,
// and batching or deferring them would change the
// indeterminate-receipt semantics resume relies on. What goes is
// the redundant parsing around them.
//
// Crash/resume equivalence, point by point:
// - The cache is write-through only. An entry is stored after the
//   checkpoint write it mirrors has completed (stamp stat'ed
//   immediately after the rename, before the findings flush), so
//   a crash loses nothing the disk did not already have; resume
//   re-parses from disk exactly as before.
// - `update`/`ensure_started_in` *take* the entry out before
//   mutating. A failed closure, integrity check, or write leaves
//   no entry behind — the next access re-parses the untouched
//   disk state, identical to the old discard-on-error behaviour.
//   A concurrent reader during a transaction likewise misses and
//   parses the pre-transaction file, as it did when the write was
//   still in flight.
// - Every hit is validated against the file's current stamp
//   (length + mtime + file identity; see `FileStamp`), so a
//   checkpoint rewritten by another process invalidates the entry
//   on next access. Cross-process writers were never locked
//   against each other (last writer wins, as before); the one new
//   residual is a foreign write landing in the microseconds
//   between our rename and the stamp stat, which would pair our
//   state with their stamp until the file next changes.
// - Cached state is exactly what `read_uncached` would produce:
//   archived-hash index cleared, dedup rebuilt from
//   `root_candidates` (the only dedup submissions in the tree
//   also push the candidate there, so a mutated-then-stored
//   state's dedup equals a fresh rebuild).
// - `rendered_ledger` caches the findings-ledger render of the
//   stored state so `update` pays one render (after) instead of
//   two (before + after). It is stored atomically with the state
//   it renders, under the same stamp.
//
// The cache lock is held only for map operations and `Arc`
// clones — never across I/O, parsing, rendering, or caller
// closures — so it adds no new serialization point. Entries are
// LRU-capped: a mature state is MB-scale and a swarm must not
// pin one per session forever.
// ---------------------------------------------------------------------------

struct CachedEngagement {
    stamp: CheckpointStamp,
    /// Canonical JSON of the stored state as persisted (snapshot +
    /// journal replay result), so the next transaction diffs
    /// against it without re-serializing the before-state.
    value: Option<std::sync::Arc<Value>>,
    state: std::sync::Arc<EngagementRuntime>,
    rendered_ledger: Option<String>,
    /// Mirror fold (corpus key/fingerprint + secret-values
    /// fingerprint) for the stored state, carried across
    /// transactions; see [`CachedMirrorFold`] for invalidation.
    mirror_fold: Option<CachedMirrorFold>,
    last_used: u64,
}

struct EngagementCache {
    entries: BTreeMap<(String, PathBuf), CachedEngagement>,
    tick: u64,
}

static STATE_CACHE: LazyLock<Mutex<EngagementCache>> = LazyLock::new(|| {
    Mutex::new(EngagementCache {
        entries: BTreeMap::new(),
        tick: 0,
    })
});

const MAX_CACHED_ENGAGEMENTS: usize = 8;

/// Validated cache hit as a shared reference: callers clone or
/// project from it *outside* the cache lock. A stamp mismatch
/// evicts the stale entry and reports a miss.
fn cache_lookup(
    session: &str,
    path: &std::path::Path,
) -> Option<std::sync::Arc<EngagementRuntime>> {
    let stamp = checkpoint_stamp(path)?;
    let mut cache = STATE_CACHE.lock().ok()?;
    let key = (session.to_string(), path.to_path_buf());
    if cache
        .entries
        .get(&key)
        .is_some_and(|entry| entry.stamp != stamp)
    {
        cache.entries.remove(&key);
        return None;
    }
    cache.tick += 1;
    let tick = cache.tick;
    let entry = cache.entries.get_mut(&key)?;
    entry.last_used = tick;
    Some(entry.state.clone())
}

/// State taken out of the cache for a transaction: the runtime
/// state, its rendered ledger, mirror fold, and serialized value.
type CachedEngagementTake = (
    EngagementRuntime,
    Option<String>,
    Option<CachedMirrorFold>,
    Option<std::sync::Arc<Value>>,
);

/// Take the validated entry out for a transaction. Removal is the
/// invalidation: whatever the transaction does next — fail, panic,
/// or write — no pre-transaction copy can be served afterwards
/// unless the transaction itself stores the post-write state.
fn cache_take(session: &str, path: &std::path::Path) -> Option<CachedEngagementTake> {
    let stamp = checkpoint_stamp(path);
    let mut cache = STATE_CACHE.lock().ok()?;
    let key = (session.to_string(), path.to_path_buf());
    let entry = cache.entries.remove(&key)?;
    if stamp.as_ref() != Some(&entry.stamp) {
        return None;
    }
    let state = std::sync::Arc::try_unwrap(entry.state).unwrap_or_else(|shared| (*shared).clone());
    Some((state, entry.rendered_ledger, entry.mirror_fold, entry.value))
}

/// The stored mirror fold for a session, when the cache entry
/// still matches the checkpoint on disk. For flush paths whose
/// state came from the cache/disk unmutated (heartbeat,
/// termination flush): the fold describes that exact state, and
/// its shape/registered-secret tests still run on use. Callers
/// holding an arbitrary caller-mutated state must not use this —
/// they pass a fresh fold so a same-length edit is refolded.
fn cache_fold_lookup(session: &str) -> Option<CachedMirrorFold> {
    let path = path(session).ok()?;
    let stamp = checkpoint_stamp(&path)?;
    let cache = STATE_CACHE.lock().ok()?;
    let entry = cache.entries.get(&(session.to_string(), path))?;
    if entry.stamp != stamp {
        return None;
    }
    entry.mirror_fold.clone()
}

fn cache_store(
    session: &str,
    path: &std::path::Path,
    stamp: Option<CheckpointStamp>,
    state: EngagementRuntime,
    rendered_ledger: Option<String>,
    mirror_fold: Option<CachedMirrorFold>,
    value: Option<std::sync::Arc<Value>>,
) {
    let Some(stamp) = stamp else {
        return;
    };
    let Ok(mut cache) = STATE_CACHE.lock() else {
        return;
    };
    cache.tick += 1;
    let tick = cache.tick;
    let key = (session.to_string(), path.to_path_buf());
    if !cache.entries.contains_key(&key) {
        while cache.entries.len() >= MAX_CACHED_ENGAGEMENTS {
            let Some(oldest) = cache
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            cache.entries.remove(&oldest);
        }
    }
    cache.entries.insert(
        key,
        CachedEngagement {
            stamp,
            value,
            state: std::sync::Arc::new(state),
            rendered_ledger,
            mirror_fold,
            last_used: tick,
        },
    );
}

fn cache_evict(session: &str, path: &std::path::Path) {
    if let Ok(mut cache) = STATE_CACHE.lock() {
        cache
            .entries
            .remove(&(session.to_string(), path.to_path_buf()));
    }
}

/// Parse the checkpoint from disk: the pre-cache `read` body.
/// Callers own existence checks and cache bookkeeping. Production
/// reads go through the cache (`read_uncached_with_value`); this
/// wrapper remains for tests asserting durable state directly.
#[cfg(test)]
fn read_uncached(session: &str, path: &std::path::Path) -> Result<EngagementRuntime> {
    Ok(read_uncached_with_value(session, path)?.0)
}

/// Parse snapshot + journal replay; also returns the replayed
/// JSON value (the exact durable state, before in-memory
/// normalization) for journal diffing.
fn read_uncached_with_value(
    session: &str,
    path: &std::path::Path,
) -> Result<(EngagementRuntime, Value)> {
    let snapshot: Value = crate::storage::read_json(path)?;
    let value = journal_replay(path, snapshot)?;
    let mut state: EngagementRuntime = serde_json::from_value(value.clone())
        .map_err(|error| anyhow::anyhow!("engagement checkpoint invalid: {error}"))?;
    ensure!(
        state.version == 1 && state.research.session_id == session,
        "engagement checkpoint version or session mismatch"
    );
    state
        .research
        .investigation
        .check_integrity()
        .map_err(anyhow::Error::msg)?;
    // Older checkpoints embedded every archived receipt hash in the main
    // state document. The append-only receipt archive already carries the
    // exact IDs, so remove that ever-growing duplicate index and resolve old
    // IDs from the archive on demand instead.
    state.archived_call_id_hashes.clear();
    for candidate in &state.root_candidates {
        state.dedup.submit(candidate.clone());
    }
    Ok((state, value))
}

pub fn read(session: &str) -> Result<Option<EngagementRuntime>> {
    let path = path(session)?;
    if !path.exists() {
        cache_evict(session, &path);
        return Ok(None);
    }
    if let Some(state) = cache_lookup(session, &path) {
        return Ok(Some((*state).clone()));
    }
    // Store only if the file held still across the parse, so the
    // stamp provably describes the bytes the state came from
    // (including a `.bak` recovery repair, which settles before
    // the second stat).
    let stamp_before = checkpoint_stamp(&path);
    let (state, value) = read_uncached_with_value(session, &path)?;
    if stamp_before.is_some() && stamp_before == checkpoint_stamp(&path) {
        cache_store(
            session,
            &path,
            stamp_before,
            state.clone(),
            None,
            None,
            Some(std::sync::Arc::new(value)),
        );
    }
    Ok(Some(state))
}

/// Borrow the state for a small projection (policy, headers, guard
/// flags) without cloning MB-scale collections the caller never
/// touches. Same validation and miss behaviour as `read`; the
/// projection runs outside every lock, so it may itself call
/// `update` afterwards (it must not call back into this module
/// from inside the closure while expecting a newer state — the
/// snapshot is the one at entry, exactly like `read`).
pub(crate) fn with_state_ref<T>(
    session: &str,
    project: impl FnOnce(&EngagementRuntime) -> T,
) -> Result<Option<T>> {
    let path = path(session)?;
    if !path.exists() {
        cache_evict(session, &path);
        return Ok(None);
    }
    if let Some(state) = cache_lookup(session, &path) {
        return Ok(Some(project(&state)));
    }
    let stamp_before = checkpoint_stamp(&path);
    let (state, value) = read_uncached_with_value(session, &path)?;
    let projected = project(&state);
    if stamp_before.is_some() && stamp_before == checkpoint_stamp(&path) {
        cache_store(
            session,
            &path,
            stamp_before,
            state,
            None,
            None,
            Some(std::sync::Arc::new(value)),
        );
    }
    Ok(Some(projected))
}

/// Whether a checkpoint exists, without parsing it. Callers that
/// only gate an `update` on existence use this; the update itself
/// still parses (or takes the cache) and surfaces corruption
/// errors exactly as the old existence-`read` did, one step later.
fn engagement_exists(session: &str) -> Result<bool> {
    Ok(path(session)?.exists())
}

/// How a transaction's closure may mutate evidence, for mirror
/// fold invalidation. `Opaque` is every general `update` caller:
/// the closure could edit a retained body same-length in place,
/// so the fold is invalidated unconditionally. `AuditedAppendOnly`
/// is reserve/observe only, whose corpus mutations are append /
/// archive-drain (shape-detectable) and which never touch the
/// secret-bearing fields; see [`CachedMirrorFold`].
#[derive(Clone, Copy, PartialEq)]
enum FoldPolicy {
    Opaque,
    AuditedAppendOnly,
}

pub fn update<T>(session: &str, f: impl FnOnce(&mut EngagementRuntime) -> Result<T>) -> Result<T> {
    update_with_fold_policy(session, f, FoldPolicy::Opaque)
}

/// Reserve/observe transaction: audited append-only evidence
/// mutation, so the mirror fold carries over (see [`FoldPolicy`]).
fn update_audited<T>(
    session: &str,
    f: impl FnOnce(&mut EngagementRuntime) -> Result<T>,
) -> Result<T> {
    update_with_fold_policy(session, f, FoldPolicy::AuditedAppendOnly)
}

fn update_with_fold_policy<T>(
    session: &str,
    f: impl FnOnce(&mut EngagementRuntime) -> Result<T>,
    fold_policy: FoldPolicy,
) -> Result<T> {
    // Engagement transactions are heartbeat activity: a hunt that
    // keeps recording tool calls must not age its heartbeat out.
    heartbeat_touch(session);
    let _guard = lock_transaction(session)?;
    let path = path(session)?;
    let (mut state, cached_ledger, mut mirror_fold, before_value) = match cache_take(session, &path)
    {
        Some(taken) => taken,
        None => {
            if !path.exists() {
                anyhow::bail!("no engagement; start investigation first");
            }
            let (state, value) = read_uncached_with_value(session, &path)?;
            (state, None, None, Some(std::sync::Arc::new(value)))
        }
    };
    if fold_policy == FoldPolicy::Opaque
        && let Some(fold) = mirror_fold.as_mut()
    {
        fold.invalidate();
    }
    state.archived_call_id_hashes.clear();
    let ledger_before = cached_ledger.unwrap_or_else(|| state.research.render_findings_ledger());
    let value = f(&mut state)?;
    // Every mutation path (observe, investigation actions, authorize)
    // funnels through this transaction, so the retention bounds are
    // enforced here once instead of at each insertion site. Best-effort
    // per collection: an archive failure keeps that collection whole
    // (and warns) rather than failing the transaction or dropping
    // evidence to save bytes.
    compact_state_collections(session, &mut state, false);
    state
        .research
        .investigation
        .check_integrity()
        .map_err(anyhow::Error::msg)?;
    // Append the transaction diff to the journal (compaction
    // rewrites the snapshot whole when due/diverged).
    let after_value = serde_json::to_value(&state)?;
    match &before_value {
        Some(before) => {
            journal_persist(&path, before, &after_value)?;
        }
        None => {
            journal_compact(&path, &after_value)?;
        }
    }
    // Stamp before the findings flush: the stamp must describe
    // the files this transaction wrote, not whatever a foreign
    // writer may land during the flush.
    let stamp = checkpoint_stamp(&path);
    let rendered_after = state.research.render_findings_ledger();
    flush_findings_ledger_rendered(
        session,
        &state,
        &ledger_before,
        None,
        Some(&rendered_after),
        &mut mirror_fold,
    );
    cache_store(
        session,
        &path,
        stamp,
        state,
        Some(rendered_after),
        mirror_fold,
        Some(std::sync::Arc::new(after_value)),
    );
    Ok(value)
}

pub fn ensure_started(session: &str, objective: &str) -> Result<()> {
    ensure_started_in(session, objective, None)
}

/// Ledger-only engagement for CTF-style tasks: the ledger, exchange/
/// receipt recording, flag audit, and findings mirror all exist,
/// without the hunt scaffold or scope ceremony. The engagement used
/// to be gated `security && !ctf`, so CTF tasks — exactly the ones
/// whose flags need provenance — ran with no ledger at all. Callers
/// may invoke this regardless of CTF classification; it is
/// idempotent and never downgrades an existing full engagement's
/// state (it only marks the session ledger-only for surfaces that
/// ask).
pub fn ensure_ledger_only(
    session: &str,
    objective: &str,
    working_dir: Option<&std::path::Path>,
) -> Result<()> {
    let evicted = LEDGER_ONLY_SESSIONS
        .lock()
        .ok()
        .and_then(|mut sessions| sessions.insert(session, ()));
    warn_registry_eviction("ledger-only", evicted);
    ensure_started_in(session, objective, working_dir)
}

/// `ensure_started` plus the session working-directory binding the
/// findings.md mirror needs.
pub fn ensure_started_in(
    session: &str,
    objective: &str,
    working_dir: Option<&std::path::Path>,
) -> Result<()> {
    if let Some(working_dir) = working_dir {
        register_working_dir(session, working_dir);
    }
    ensure_findings_heartbeat(session);
    let _guard = lock_transaction(session)?;
    let path = path(session)?;
    let stamp_before = checkpoint_stamp(&path);
    // Take-or-parse like `update`: a failure below leaves no cache
    // entry, so the next contact re-reads the disk state. The
    // mutations below (scope fill, compaction drain, coverage
    // planning) are append/drain-class for evidence, so the fold
    // carries over under its shape test.
    let mut mirror_fold = None;
    let mut before_value = None;
    let existing = match cache_take(session, &path) {
        Some((state, _, fold, value)) => {
            mirror_fold = fold;
            before_value = value;
            Some(state)
        }
        None if path.exists() => {
            let (state, value) = read_uncached_with_value(session, &path)?;
            before_value = Some(std::sync::Arc::new(value));
            Some(state)
        }
        None => None,
    };
    if let Some(mut state) = existing {
        // An operator scope installed for this session (run-mode env
        // declaration, CLI target) must reach the durable state even
        // when the engagement predates the install — otherwise the
        // finalize path sees no policy and records scope-unverified
        // findings for a hunt the operator did scope. Only fills
        // gaps: an existing durable policy/grant is never overwritten
        // by the in-memory registry.
        let mut changed = false;
        if state.policy.is_none()
            && let Some(policy) = crate::tool::scope::session_scope_policy(session)
        {
            state.policy = Some(policy);
            changed = true;
        }
        if state.scope_grant.is_none()
            && let Some(grant) = crate::tool::scope::session_scope_grant(session)
        {
            state.scope_grant = Some(grant);
            changed = true;
        }
        // A resumed checkpoint written before these bounds existed (or
        // grown past them between transactions) compacts on first
        // contact, not only after the next mutation.
        if compact_state_collections(session, &mut state, true) {
            changed = true;
        }
        // Coverage matrix planning is hunt-start work, not something
        // the model must remember: seed every recorded surface
        // against the shipped class universe on first contact (and
        // repair engagements that started before planning existed).
        // Ledger-only (CTF) sessions skip the hunt scaffold entirely.
        if !is_ledger_only(session) && crate::operator_handoff::plan_coverage_matrix(&mut state) > 0
        {
            changed = true;
        }
        let after_value = serde_json::to_value(&state)?;
        let stamp = if changed {
            match &before_value {
                Some(before) => {
                    journal_persist(&path, before, &after_value)?;
                }
                None => {
                    journal_compact(&path, &after_value)?;
                }
            }
            checkpoint_stamp(&path)
        } else if stamp_before.is_some() && stamp_before == checkpoint_stamp(&path) {
            // Unchanged state, file held still: the stamp provably
            // describes the state being stored.
            stamp_before
        } else {
            None
        };
        // Even with no state change, the cwd mirror may not exist yet
        // (engagement predates the binding, or a fresh checkout).
        // Passing the current render as the baseline skips the ledger
        // rewrite; the mirror still repairs a missing/stale section.
        let rendered = state.research.render_findings_ledger();
        flush_findings_ledger_rendered(
            session,
            &state,
            &rendered,
            None,
            Some(&rendered),
            &mut mirror_fold,
        );
        cache_store(
            session,
            &path,
            stamp,
            state,
            Some(rendered),
            mirror_fold,
            Some(std::sync::Arc::new(after_value)),
        );
        return Ok(());
    }
    let state = EngagementRuntime {
        version: 1,
        // Operator-installed session scope (never model-supplied:
        // the registry is only written by operator channels and
        // restore) becomes the engagement's durable policy + grant.
        policy: crate::tool::scope::session_scope_policy(session),
        research: ResearchSession::new(session, objective),
        ledger: ResourceLedger::default(),
        calls: BTreeMap::new(),
        exchanges: Vec::new(),
        plans: BTreeMap::new(),
        in_flight: BTreeMap::new(),
        proofs: BTreeMap::new(),
        dedup: Deduplicator::new(),
        root_candidates: Vec::new(),
        adjudications: BTreeMap::new(),
        retests: BTreeMap::new(),
        session_guard: None,
        controls: Default::default(),
        coverage: Default::default(),
        invalid_measurements: Default::default(),
        phase_started_at: None,
        dispatch_attempts: Default::default(),
        bundles: Default::default(),
        dns: Default::default(),
        active_queue: Default::default(),
        setup_intents: Default::default(),
        parked: Default::default(),
        session_headers: Default::default(),
        scope_grant: crate::tool::scope::session_scope_grant(session),
        archived_exchanges: 0,
        archived_receipts: 0,
        archived_call_id_hashes: Default::default(),
        unrecorded_network_calls: 0,
        unrecorded_network: Vec::new(),
        parked_details: BTreeMap::new(),
        mutating_requests: BTreeMap::new(),
        oob_listener_started_at: None,
        oob_last_hit_at: None,
        last_operator_decision: None,
    };
    let mut state = state;
    if !is_ledger_only(session) {
        crate::operator_handoff::plan_coverage_matrix(&mut state);
    }
    let after_value = serde_json::to_value(&state)?;
    journal_compact(&path, &after_value)?;
    let stamp = checkpoint_stamp(&path);
    // The findings ledger exists from hunt start, not from whenever
    // the agent first remembers to write one: an empty render differs
    // from the empty baseline, so this always writes the initial file.
    let rendered = state.research.render_findings_ledger();
    flush_findings_ledger_rendered(session, &state, "", None, Some(&rendered), &mut mirror_fold);
    cache_store(
        session,
        &path,
        stamp,
        state,
        Some(rendered),
        mirror_fold,
        Some(std::sync::Arc::new(after_value)),
    );
    Ok(())
}

pub fn hunt_directory(session: &str) -> Result<PathBuf> {
    Ok(path(session)?.with_extension("").join("hunt"))
}

/// The human-facing findings ledger for a session's hunt: the same
/// hunt directory that already holds each finding's report bundle.
pub fn findings_ledger_path(session: &str) -> Result<PathBuf> {
    Ok(hunt_directory(session)?.join("FINDINGS.md"))
}

/// Rewrite the generated ledger from the given checkpoint.
///
/// Returns whether the file changed. This is the explicit repair path for the
/// audit: a resumed session whose ledger was written by an older renderer (or
/// lost between the checkpoint write and the export) can be brought back into
/// agreement without fabricating a state change. It only ever writes the
/// canonical rendering of `state`; it never edits the checkpoint, and taking
/// the state as an argument keeps the ledger aligned with the exact record
/// being audited rather than a second disk read that may have moved on.
pub fn refresh_findings_ledger(session: &str, state: &EngagementRuntime) -> Result<bool> {
    let path = findings_ledger_path(session)?;
    let current = std::fs::read_to_string(&path).ok();
    let rendered = render_exported_ledger(state);
    // Fresh fold: `state` is caller-supplied and may carry a
    // same-length evidence edit the cached fold cannot see.
    let mut fold = None;
    if current.as_deref() == Some(rendered.as_str()) {
        mirror_findings_with_exported_ledger(session, state, None, &rendered, &mut fold);
        return Ok(false);
    }
    write_findings_ledger(&path, &rendered)?;
    mirror_findings_with_exported_ledger(session, state, None, &rendered, &mut fold);
    Ok(true)
}

/// Write the already rendered+redacted findings ledger to `path`:
/// exact registered/header secret values never reach disk, and the
/// caller renders once for every destination.
fn write_findings_ledger(path: &std::path::Path, exported_ledger: &str) -> Result<()> {
    crate::alphacode_security_core::research_session::write_private_atomic(
        path,
        exported_ledger.as_bytes(),
    )?;
    Ok(())
}

/// Best-effort incremental export of the findings ledger.
///
/// The ledger used to exist only if the agent remembered to maintain
/// it, so hunts that were terminated mid-flight left no findings file
/// at all — the record of what had been proven died with the process
/// even though the engagement state itself was durable. This flush is
/// wired into the two points that already bracket every state change
/// (`ensure_started` and the `update` transaction): whenever the
/// rendered ledger differs from `rendered_before`, the file on disk is
/// brought up to date. Export is deliberately not part of the
/// transaction — a failed export warns and the state write stands,
/// because losing a finding from the durable state to save its
/// human-readable rendering would invert the priorities.
fn flush_findings_ledger(
    session: &str,
    state: &EngagementRuntime,
    rendered_before: &str,
    reason: Option<&str>,
) {
    // Fresh fold: this wrapper's callers hold caller-supplied or
    // termination state; transaction/heartbeat paths pass their
    // carried fold to the rendered variant directly.
    let mut fold = None;
    flush_findings_ledger_rendered(session, state, rendered_before, reason, None, &mut fold);
}

/// [`flush_findings_ledger`] with the current rendering supplied by
/// a caller that already rendered it as its baseline (heartbeat,
/// ensure-started): one render per flush, not two.
fn flush_findings_ledger_rendered(
    session: &str,
    state: &EngagementRuntime,
    rendered_before: &str,
    reason: Option<&str>,
    rendered_now: Option<&str>,
    fold: &mut Option<CachedMirrorFold>,
) {
    // Render once per flush: the change comparison, the hunt-dir
    // ledger, and the cwd mirror all consume this rendering (the
    // redacted form is likewise computed at most once, and only
    // when something will actually be written or mirrored).
    let rendered_owned;
    let rendered_now = match rendered_now {
        Some(rendered) => rendered,
        None => {
            rendered_owned = state.research.render_findings_ledger();
            &rendered_owned
        }
    };
    let ledger_changed = rendered_now != rendered_before;
    let mut exported_ledger = None;
    // The hunt-dir ledger only rewrites when its rendering changed;
    // the cwd mirror is attempted on every flush (read-compare
    // inside) so agent edits/agent-authored staleness in findings.md
    // are repaired on the next recorded update, not never.
    if ledger_changed {
        let exported = redact_for_export(state, rendered_now);
        let written =
            findings_ledger_path(session).and_then(|path| write_findings_ledger(&path, &exported));
        if let Err(error) = written {
            crate::logging::warn(&format!("findings ledger export failed: {error}"));
        }
        exported_ledger = Some(exported);
    }
    // Mirror on every flush, but skip recomposing (render + redact)
    // when the ledger is unchanged, no finalize reason is being
    // recorded, and the file already carries a runtime section with
    // no exact secret value in it. A missing section (agent deleted
    // it, fresh checkout) or a newly registered secret forces repair.
    // A resumed engagement that predates the handoff artifacts has
    // no scope-request file yet; that absence also forces the flush
    // so the artifact exists from first contact, not first mutation.
    let handoff_missing = hunt_directory(session)
        .map(|dir| !dir.join("operator-scope-request.json").exists())
        .unwrap_or(false);
    if reason.is_none()
        && !ledger_changed
        && !handoff_missing
        && mirror_is_current_with_fold(session, state, fold)
    {
        return;
    }
    let exported_ledger = exported_ledger.unwrap_or_else(|| redact_for_export(state, rendered_now));
    mirror_findings_with_exported_ledger(session, state, reason, &exported_ledger, fold);
    // Operator handoff artifacts ride the same flush, gated on a
    // ledger change or a finalize reason so an unchanged hunt does
    // not re-render them on every transaction: the structured scope
    // request (exact install commands), the watermarked submission
    // report, and the decision request. Best-effort like the mirror:
    // a failed artifact warns, the durable state stands.
    if ledger_changed || reason.is_some() || handoff_missing {
        if let Err(error) =
            crate::operator_handoff::write_scope_request(session, state, &[], &[], None, None)
        {
            crate::logging::warn(&format!("operator scope request export failed: {error}"));
        }
        if !state.research.findings.is_empty() {
            if let Err(error) = crate::operator_handoff::write_submission_report(session, state) {
                crate::logging::warn(&format!("submission report export failed: {error}"));
            }
            if let Err(error) = crate::operator_handoff::write_decision_request(session, state) {
                crate::logging::warn(&format!("operator decision request export failed: {error}"));
            }
        }
    }
}

/// Whether cwd findings.md already carries a runtime section free of
/// exact secret values. A stamp hit (same file stamp, same secret
/// set as the last verified verdict) answers without reading the
/// file; anything else falls back to the full read and re-stamps.
#[cfg(test)]
fn mirror_is_current(session: &str, state: &EngagementRuntime) -> bool {
    // Fresh fold: test callers mutate `state` in place between
    // calls, including same-length evidence edits.
    let mut fold = None;
    mirror_is_current_with_fold(session, state, &mut fold)
}

fn mirror_is_current_with_fold(
    session: &str,
    state: &EngagementRuntime,
    fold: &mut Option<CachedMirrorFold>,
) -> bool {
    let Some(working_dir) = working_dir_for(session) else {
        return true; // Nothing to mirror; do not recompose pointlessly.
    };
    let path = working_dir.join("findings.md");
    // Stamp-hit path first, from the carried fold: no corpus
    // refold and no exact-secret derivation when evidence and
    // registered secrets are unchanged since the fold was taken.
    let fold = fold.get_or_insert_with(CachedMirrorFold::new);
    let (corpus_fingerprint, secrets_fingerprint) = fold.fingerprints(state, None);
    if let Some(file) = file_stamp(&path)
        && let Ok(stamps) = MIRROR_STAMPS.lock()
        && let Some(stamp) = stamps.get(&(session.to_string(), path.clone()))
        && stamp.file == file
        && stamp.secrets_fingerprint == secrets_fingerprint
        && stamp.corpus_fingerprint == corpus_fingerprint
    {
        return stamp.current;
    }
    let secrets = exact_secret_values(state);
    let Ok(existing) = std::fs::read_to_string(&path) else {
        return false;
    };
    record_mirror_stamp(session, &path, state, &existing, fold);
    existing.contains(RUNTIME_SECTION_START)
        && existing.contains(RUNTIME_SECTION_END)
        && !secrets
            .iter()
            .any(|value| existing.contains(value.as_str()))
        && agent_sections_clean(state, &existing)
}
pub fn hunt_phase(session: &str) -> Result<crate::alphacode_security_core::engagement::Engagement> {
    let root = hunt_directory(session)?;
    if root.join("phase.json").exists() {
        crate::alphacode_security_core::engagement::Engagement::resume(root)
            .map_err(anyhow::Error::msg)
    } else {
        Ok(crate::alphacode_security_core::engagement::Engagement::new(
            root,
        ))
    }
}

/// How a finding's endpoint stood against scope at validation time.
///
/// The distinction this type exists for (audit P3/W4): "no policy was
/// installed" and "a policy was installed and this endpoint is
/// outside it" used to collapse into one refusal, which made
/// structured findings impossible in run mode — the model bypassed
/// to unchecked prose. Now the first records the finding as
/// scope-unverified (visible on every surface that renders the
/// decision), and only the second refuses. Model-supplied scope
/// still grants nothing: a policy reaches this function only from
/// operator channels or a restored engagement.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "status")]
pub enum ScopeVerification {
    /// Endpoint matched the installed operator policy.
    Verified {
        /// Granting channel, when recorded (`operator_env:…`).
        #[serde(default)]
        grant_source: Option<String>,
        /// The in-scope rule that matched.
        matched_rule: String,
    },
    /// No policy was installed, so scope could not be checked. The
    /// finding stands on its proof, labelled unverified — never
    /// silently upgraded to approved.
    #[default]
    UnverifiedNoPolicy,
}

impl ScopeVerification {
    pub fn label(&self) -> String {
        match self {
            Self::Verified {
                grant_source,
                matched_rule,
            } => match grant_source {
                Some(source) => {
                    format!("scope verified against operator grant ({source}), rule {matched_rule}")
                }
                None => format!("scope verified against installed policy, rule {matched_rule}"),
            },
            Self::UnverifiedNoPolicy => {
                "scope unverified: no operator scope policy was installed for this session"
                    .to_string()
            }
        }
    }
}

/// Proof artifacts a finding presents, for the class-proof gate.
///
/// Presented artifacts are derived from evidence only: the recorded
/// baseline/treatment pair and test exchange, plus hashed derived
/// evidence artifacts (HAR/callback/screenshot records).
/// `proof_artifact:<kind>` tags and self-declared kinds are claims,
/// not evidence, and no longer satisfy the gate.
fn presented_proof_artifacts(
    finding: &crate::alphacode_security_core::Finding,
) -> std::collections::BTreeSet<crate::alphacode_security_core::class_proof::ProofArtifactKind> {
    // Single source of truth: derivation lives on the finding.
    finding.presented_proof_artifacts()
}

/// The claim variant a finding declares (`proof_variant:time_based`
/// tag/note), for class-proof rows that prove differently by variant.
fn declared_proof_variant(finding: &crate::alphacode_security_core::Finding) -> Option<String> {
    finding.declared_proof_variant()
}

/// The class-proof gate (audit P6): a finding missing its class's
/// required proof artifact is an observation, not a finding, and is
/// refused here with the missing artifact named — previously
/// `class_proof::evaluate` had zero production callers, so the label
/// came from the hypothesis and nothing checked the evidence
/// established the class.
fn enforce_class_proof(finding: &crate::alphacode_security_core::Finding) -> Result<()> {
    use crate::alphacode_security_core::class_proof::{ProofGateVerdict, evaluate};
    let presented = presented_proof_artifacts(finding);
    let variant = declared_proof_variant(finding);
    match evaluate(&finding.vuln_class, variant.as_deref(), &presented) {
        ProofGateVerdict::Finding | ProofGateVerdict::NoRequirement => Ok(()),
        ProofGateVerdict::Observation { missing } => {
            let missing: Vec<String> = missing
                .iter()
                .map(|kind| {
                    let slug = serde_json::to_value(kind)
                        .ok()
                        .and_then(|value| value.as_str().map(str::to_string))
                        .unwrap_or_else(|| format!("{kind:?}"));
                    format!(
                        "{} (derived evidence `{slug}`: recorded baseline/treatment pair, callback/HAR/screenshot artifact — a tag alone does not count)",
                        kind.describe()
                    )
                })
                .collect();
            Err(anyhow::anyhow!(
                "finding downgraded to observation: class `{}` requires proof artifact(s) \
                 the recorded evidence does not derive: {}. {} Record the \
                 baseline/treatment pair or attach the hashed evidence artifact, or \
                 record this as an observation under the class the evidence does support.",
                finding.vuln_class.as_str(),
                missing.join("; "),
                crate::alphacode_security_core::class_proof::PROOF_GATE_RULE
            ))
        }
    }
}

pub(crate) fn validate_hunt_finding(
    state: &EngagementRuntime,
    finding: &crate::alphacode_security_core::Finding,
    policy: Option<&crate::alphacode_security_core::ScopePolicy>,
) -> Result<(
    crate::alphacode_security_core::validation::ValidationResult,
    ScopeVerification,
)> {
    use crate::alphacode_security_core::{
        EngagementMode, LiveScope, ScopeDecision, SecurityContext, ValidationEngine,
    };
    ensure!(
        state.proofs.contains_key(&finding.id) && finding.is_reportable(&state.exchanges),
        "finding needs independently recorded proof"
    );
    let endpoint = finding
        .endpoint
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("finding endpoint required"))?;
    // A policy with no rules at all is the default value callers used
    // to substitute for "none installed"; treat it as none, so the
    // distinction below is about operator declaration, not about
    // which default a caller picked.
    let policy = policy.filter(|policy| {
        !policy.in_scope.is_empty()
            || !policy.out_of_scope.is_empty()
            || !policy.excluded_vuln_classes.is_empty()
    });
    let scope_verification = match policy {
        Some(policy) => {
            ensure!(
                !policy
                    .excluded_vuln_classes
                    .iter()
                    .any(|class| class == finding.vuln_class.as_str().as_ref()),
                "finding class is excluded by the installed policy"
            );
            match crate::alphacode_security_core::decide(policy, endpoint) {
                ScopeDecision::Allowed { matched } => ScopeVerification::Verified {
                    grant_source: state.scope_grant.as_ref().map(|grant| grant.source.clone()),
                    matched_rule: matched,
                },
                ScopeDecision::Denied { reason } => {
                    anyhow::bail!(
                        "finding endpoint outside installed scope: {endpoint} ({reason}).                          A policy is installed for this session, so an out-of-scope endpoint                          is refused, not recorded."
                    )
                }
                ScopeDecision::Pending => {
                    anyhow::bail!(
                        "finding endpoint outside installed scope: {endpoint} matches no                          in-scope rule. A policy is installed for this session, so an                          unmatched endpoint is refused, not recorded."
                    )
                }
            }
        }
        // No operator policy: record scope-unverified. Refusing here
        // is what made structured findings impossible in run mode
        // and pushed hunts into unchecked prose.
        None => ScopeVerification::UnverifiedNoPolicy,
    };
    enforce_class_proof(finding)?;
    let context = SecurityContext::new(
        state.research.session_id.clone(),
        state.research.objective.clone(),
        LiveScope::new(EngagementMode::BugBounty, endpoint.into()),
    );
    Ok((
        ValidationEngine::validate(finding, &context),
        scope_verification,
    ))
}

/// The full decision bundle for one finding: the seven validation gates,
/// the adversarial review that tried to disprove it (with its confidence
/// adjustment applied), an independent arbitration verdict over that
/// review, and an evidence-capped severity assessment. This is the one
/// decision path every reporting surface consumes — before it existed,
/// the gates ran alone and the review, arbitration and severity layers
/// were test-only code that no hunt ever executed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FindingDecision {
    pub validation: crate::alphacode_security_core::validation::ValidationResult,
    pub arbitration: crate::alphacode_security_core::arbitration::VerifierVerdict,
    pub severity_assessment: crate::alphacode_security_core::SeverityAssessment,
    /// Scope standing at validation time (verified against the
    /// operator grant, or recorded scope-unverified).
    #[serde(default)]
    pub scope_verification: ScopeVerification,
}

/// Run the full decision path for a finding that already passed the
/// proof and scope gates in [`validate_hunt_finding`]. `policy` is
/// `None` when no operator scope is installed: the finding is then
/// recorded scope-unverified rather than refused (audit P3).
pub(crate) fn decide_hunt_finding(
    state: &EngagementRuntime,
    finding: &crate::alphacode_security_core::Finding,
    policy: Option<&crate::alphacode_security_core::ScopePolicy>,
) -> Result<FindingDecision> {
    use crate::alphacode_security_core::{QualityControl, SeverityAssessment, VerifierVerdict};
    // Derive the finding's auth context from its proof exchange before any
    // consumer reads it: the adversarial review's IDOR disproof branch keys
    // on `auth_context == "unauthenticated"`, and the field otherwise sits
    // at its `"unknown"` initialiser forever. The caller's finding is not
    // mutated; the finalize path populates its own stored copy the same way.
    let mut finding = finding.clone();
    finding.populate_auth_context_from_proof();
    let finding = &finding;
    let (mut validation, scope_verification) = validate_hunt_finding(state, finding, policy)?;
    let review = QualityControl::adversarial_review(finding, &validation, "validation_engine");
    validation.final_confidence = QualityControl::apply_confidence_adjustment(
        validation.final_confidence,
        review.confidence_adjustment,
    );
    // The arbitration verdict is the second, independent opinion: the
    // proof gate already verified the finding against the recorded
    // exchanges (that is what `validate_hunt_finding` ensured), so
    // `reproduced` is true; the review supplies the disproof attempts
    // and alternative explanations the verdict weighs.
    let arbitration = VerifierVerdict::decide(
        finding.id.clone(),
        "adversarial_review".to_string(),
        true,
        review.alternative_explanations.clone(),
        review.attempted_disproof.clone(),
    );
    validation.adversarial_review = Some(review);
    let severity_assessment =
        SeverityAssessment::assess(&severity_input(state, finding, policy, &validation));
    Ok(FindingDecision {
        validation,
        arbitration,
        severity_assessment,
        scope_verification,
    })
}

/// Host of a URL or bare hostname, if the string parses as either.
fn host_of_url(value: &str) -> Option<String> {
    if let Ok(parsed) = url::Url::parse(value) {
        return parsed.host_str().map(str::to_string);
    }
    // Bare hostname without a scheme.
    let host = value.trim().trim_end_matches('/');
    if !host.is_empty() && !host.contains('/') && !host.contains(' ') {
        return Some(host.to_ascii_lowercase());
    }
    None
}

/// The operator's target root: the host of the first recorded exchange,
/// else the host of the first investigation lead's asset, else the hunt
/// objective itself. The operator's analyze handler reads the discovered
/// surface, not the root, so the fallback only labels the scope.
fn operator_target_root(state: &EngagementRuntime) -> String {
    for exchange in &state.exchanges {
        if let Some(host) = host_of_url(&exchange.url) {
            return host;
        }
    }
    for lead in state.research.investigation.leads().values() {
        if let Some(host) = host_of_url(&lead.asset) {
            return host;
        }
    }
    state.research.objective.clone()
}

/// Build the operator's view of the live hunt surface from recorded
/// exchanges (real request/response observations) and investigation
/// leads (assets under test). Endpoints carry their observed method,
/// path and status; `requires_auth` is set only on a 401/403, so an
/// endpoint is never assumed authenticated — the operator's
/// auth-bypass hypothesis fires only on observed evidence. Hosts come
/// from exchange URLs and lead assets.
fn operator_scope(state: &EngagementRuntime) -> crate::alphacode_security_core::LiveScope {
    use crate::alphacode_security_core::{
        DiscoveredEndpoint, DiscoveredHost, EngagementMode, LiveScope,
    };
    let mut scope = LiveScope::new(EngagementMode::BugBounty, operator_target_root(state));
    for exchange in &state.exchanges {
        let path = url::Url::parse(&exchange.url)
            .map(|parsed| parsed.path().to_string())
            .unwrap_or_default();
        scope.add_endpoint(DiscoveredEndpoint {
            url: exchange.url.clone(),
            method: exchange.method.clone(),
            path,
            status_code: Some(exchange.status),
            requires_auth: matches!(exchange.status, 401 | 403),
            discovered_by: exchange.source_tool.clone(),
            ..Default::default()
        });
        if let Some(host) = host_of_url(&exchange.url) {
            scope.add_host(DiscoveredHost {
                hostname: host,
                ip_addresses: Vec::new(),
                ports: Vec::new(),
                technologies: Vec::new(),
                services: Vec::new(),
            });
        }
    }
    for lead in state.research.investigation.leads().values() {
        if let Some(host) = host_of_url(&lead.asset) {
            scope.add_host(DiscoveredHost {
                hostname: host,
                ip_addresses: Vec::new(),
                ports: Vec::new(),
                technologies: Vec::new(),
                services: Vec::new(),
            });
        }
    }
    scope
}

/// Ask the security operator what to do next with the hunt's live
/// surface, following the `decide_hunt_finding` pattern: build a
/// `SecurityContext` from the runtime's own state and run one operator
/// action over it. `AnalyzeAndHypothesize` reads only the discovered
/// surface, so the context carries no hypotheses or findings of its
/// own — the operator derives its next actions and agent assignments
/// from the endpoints, hosts and technologies the hunt actually
/// recorded.
fn decide_hunt_step(
    state: &EngagementRuntime,
) -> Result<crate::alphacode_security_core::OperatorDecision> {
    use crate::alphacode_security_core::{OperatorAction, SecurityContext, SecurityOperator};
    let context = SecurityContext::new(
        state.research.session_id.clone(),
        state.research.objective.clone(),
        operator_scope(state),
    );
    Ok(SecurityOperator::decide(
        &context,
        OperatorAction::AnalyzeAndHypothesize,
    ))
}

/// Build the severity-assessment input from the finding, its recorded
/// proof and the installed program policy. The evidence tier is derived
/// conservatively: a verified, baseline-distinguished proof supports
/// `Reproduced`; `ImpactValidated` is granted only when the finding
/// itself records demonstrated impact — nothing here invents impact
/// the hunt did not establish, and without it the assessor's own
/// Medium cap applies.
fn severity_input(
    state: &EngagementRuntime,
    finding: &crate::alphacode_security_core::Finding,
    policy: Option<&crate::alphacode_security_core::ScopePolicy>,
    validation: &crate::alphacode_security_core::validation::ValidationResult,
) -> crate::alphacode_security_core::SeverityAssessmentInput {
    use crate::alphacode_security_core::{
        ProgramPolicy, SeverityAssessmentInput, SeverityEvidenceTier, category_natural_severity,
        duplicate_risk::KnownReport,
    };
    let demonstrated_impact = finding
        .impact
        .as_ref()
        .map(|impact| {
            [
                ("confidentiality", &impact.confidentiality),
                ("integrity", &impact.integrity),
                ("availability", &impact.availability),
                ("business impact", &impact.business_impact),
                ("affected users", &impact.affected_users),
                ("data sensitivity", &impact.data_sensitivity),
            ]
            .iter()
            .filter_map(|(label, value)| {
                value
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(|value| format!("{label}: {value}"))
            })
            .collect::<Vec<_>>()
            .join("; ")
        })
        .unwrap_or_default();
    let evidence_tier = if demonstrated_impact.is_empty() {
        SeverityEvidenceTier::Reproduced
    } else {
        SeverityEvidenceTier::ImpactValidated
    };
    let mut preconditions = finding
        .reproduction
        .as_ref()
        .map(|reproduction| reproduction.preconditions.clone())
        .unwrap_or_default();
    if !finding.auth_context.is_empty() && finding.auth_context != "unknown" {
        preconditions.push(format!("auth context: {}", finding.auth_context));
    }
    SeverityAssessmentInput {
        evidence_tier,
        category_suggested_severity: Some(category_natural_severity(&finding.vuln_class)),
        underlying_defect: finding.title.clone(),
        preconditions,
        demonstrated_behavior: state
            .proofs
            .get(&finding.id)
            .map(|proof| proof.observed_behavior.clone())
            .unwrap_or_default(),
        demonstrated_impact,
        // Unverified consequences and mitigations ride on the finding's
        // notes under explicit prefixes — the same notes convention
        // `FindingReport::from_finding` already uses for "remediation:".
        // Notes without a prefix are observations, not chains, and are
        // never promoted into the assessment.
        hypothetical_impacts: finding
            .notes
            .iter()
            .filter_map(|note| {
                note.strip_prefix("chain:")
                    .or_else(|| note.strip_prefix("hypothetical:"))
                    .map(|text| text.trim().to_string())
                    .filter(|text| !text.is_empty())
            })
            .collect(),
        mitigations: finding
            .notes
            .iter()
            .filter_map(|note| {
                note.strip_prefix("mitigation:")
                    .map(|text| text.trim().to_string())
                    .filter(|text| !text.is_empty())
            })
            .collect(),
        rationale_basis: format!(
            "Assessed on the engagement decision path from the recorded proof; validation \
             gates {}/7 passed, final confidence {} after adversarial review.",
            validation.gates.iter().filter(|gate| gate.passed).count(),
            validation.final_confidence.as_str(),
        ),
        cvss: None,
        program_policy_context: None,
        candidate_title: Some(finding.title.clone()),
        candidate_endpoint: finding.endpoint.clone(),
        candidate_class: Some(finding.vuln_class.as_str().into_owned()),
        // Duplicate risk is scored against the run's own other findings:
        // the same root cause finalized twice is the duplicate a hunter
        // most needs flagged before submission.
        known_reports: state
            .research
            .findings
            .iter()
            .filter(|other| other.id != finding.id)
            .map(|other| KnownReport {
                title: other.title.clone(),
                endpoint: other.endpoint.clone().unwrap_or_default(),
                vuln_class: other.vuln_class.as_str().into_owned(),
                source: "this_run".to_string(),
            })
            .collect(),
        // The installed scope policy is the program policy the operator
        // actually supplied: its excluded classes are the program's
        // out-of-scope classes. No separate known-issue list exists in
        // the installed policy, so that gate stays empty rather than
        // being fabricated.
        program_policy: Some(ProgramPolicy {
            known_issue_classes: Vec::new(),
            out_of_scope_classes: policy
                .map(|policy| policy.excluded_vuln_classes.clone())
                .unwrap_or_default(),
        }),
    }
}

pub fn ranked_hunt_queue(
    state: &EngagementRuntime,
    policy: &crate::alphacode_security_core::ScopePolicy,
) -> Vec<crate::alphacode_security_core::probe_runtime::ProbeBudget> {
    use crate::alphacode_security_core::probe_runtime::ProbeBudget;
    let mut selected = std::collections::BTreeSet::new();
    let mut queue = Vec::new();
    while queue.len() < 12 {
        let next = state.research.investigation.next_matching_with_controls(
            policy,
            u32::MAX,
            u32::MAX,
            &state.controls,
            |lead| {
                lead.research.plan.as_ref().is_some_and(|plan| {
                    state.dispatch_attempts.get(&lead.id).copied().unwrap_or(0)
                        < u32::from(plan.attempt_budget)
                }) && !state.parked.contains_key(&lead.id)
                    && !state.in_flight.contains_key(&lead.id)
                    && !selected.contains(&lead.id)
                    && state.plans.contains_key(&lead.id)
                    && state.controls.should_continue(&lead.asset, &lead.category)
            },
        );
        let Some(lead) = next else {
            break;
        };
        // A lead without a structured plan has no oracle to budget a probe
        // against; skip it instead of asserting the plan exists.
        let Some(experiment) = lead.research.plan.as_ref() else {
            continue;
        };
        selected.insert(lead.id.clone());
        queue.push(ProbeBudget {
            hypothesis_id: lead.id.clone(),
            oracle: experiment.success_oracle.clone(),
            counter_hypothesis: experiment.expected_secure_behavior.clone(),
            reopen_condition: experiment.reopen_condition.clone(),
            attempts_max: u32::from(experiment.attempt_budget),
            attempts: state.dispatch_attempts.get(&lead.id).copied().unwrap_or(0),
            parked: false,
            ttl: Default::default(),
        });
    }
    queue
}

/// Serialize the ranked hunt queue for publication. Ordering, scores and
/// per-entry rationales come from the priority engine's `rank` over each
/// lead's derived inputs — with the control-ledger verdict for the lead's
/// (asset, category) fed in, so a lead whose control already demonstrably
/// works is published deprioritized (with the rationale saying so) instead
/// of competing on its raw impact estimate alone.
fn scored_queue_entries(
    state: &EngagementRuntime,
    policy: &crate::alphacode_security_core::ScopePolicy,
) -> Vec<serde_json::Value> {
    let queue = ranked_hunt_queue(state, policy);
    let inputs: Vec<(
        String,
        crate::alphacode_security_core::priority_score::PriorityInputs,
    )> = queue
        .iter()
        .filter_map(|entry| {
            let lead = &state.research.investigation.leads()[&entry.hypothesis_id];
            lead.priority_inputs(lead.control_ok(&state.controls))
                .map(|inputs| (entry.hypothesis_id.clone(), inputs))
        })
        .collect();
    let ranked = crate::alphacode_security_core::priority_score::rank(inputs);
    ranked
        .iter()
        .filter_map(|scored| {
            let entry = queue.iter().find(|e| e.hypothesis_id == scored.id)?;
            let mut value = serde_json::to_value(entry).ok()?;
            value["score"] = json!(scored.score);
            value["rationale"] = json!(scored.rationale);
            value["inadmissible"] = json!(scored.inadmissible);
            Some(value)
        })
        .collect()
}

pub fn refresh_hunt_queue(
    session: &str,
    policy: &crate::alphacode_security_core::ScopePolicy,
) -> Result<()> {
    update(session, |state| {
        let scored = scored_queue_entries(state, policy);
        state.active_queue = scored
            .iter()
            .filter_map(|value| value["hypothesis_id"].as_str().map(str::to_string))
            .collect();
        crate::alphacode_security_core::research_session::write_private_atomic(
            &hunt_directory(session)?.join("hypotheses.json"),
            redact_for_export(state, &serde_json::to_string_pretty(&scored)?).as_bytes(),
        )?;
        // The operator's next-step decision rides alongside the ranked
        // queue so the live loop reads both on every refresh: which
        // boundary to test next, which skills to load, which specialist
        // agent to spawn — derived from the surface the hunt actually
        // recorded, not from a stale plan.
        let decision = decide_hunt_step(state)?;
        crate::alphacode_security_core::research_session::write_private_atomic(
            &hunt_directory(session)?.join("operator_decision.json"),
            redact_for_export(state, &serde_json::to_string_pretty(&decision)?).as_bytes(),
        )?;
        // Consume the decision, don't just file it (audit P6: the
        // JSON was write-only). Mirrored into state, it surfaces in
        // `summary()` — which status/export/rank return to the model
        // — so the next-step guidance reaches the loop that acts on
        // it instead of only a post-mortem reader.
        state.last_operator_decision = Some(serde_json::to_value(&decision)?);
        Ok(())
    })
}

/// Build phase exits from the authoritative runtime, never supplied pass flags.
pub fn publish_hunt_phase(
    state: &EngagementRuntime,
    phase: &crate::alphacode_security_core::engagement::Engagement,
    policy: &crate::alphacode_security_core::ScopePolicy,
) -> Result<()> {
    use crate::alphacode_security_core::{
        engagement::{DemonstratedEdge, FindingValidation, HuntPhase},
        gap_audit::{CellState, CoverageRow},
    };
    match phase.phase() {
        HuntPhase::Scope => {
            ensure!(
                !policy.in_scope.is_empty(),
                "operator-installed scope required"
            );
            phase.write_artifact("scope.json", &serde_json::to_vec_pretty(&json!({
                "assets":policy.in_scope.iter().map(serde_json::to_string).collect::<std::result::Result<Vec<_>, _>>()?,
                "exclusions":policy.out_of_scope.iter().map(serde_json::to_string).collect::<std::result::Result<Vec<_>, _>>()?,
                "methods":["tool-specific authorization gates"],
                "limits":{"requests_per_second":policy.max_rate_rps,"concurrency":policy.max_concurrent},
                "policy_hash":hex::encode(Sha256::digest(serde_json::to_vec(policy)?)), "policy":policy
            }))?)?;
        }
        HuntPhase::Rank => {
            let scored = scored_queue_entries(state, policy);
            phase.write_artifact("hypotheses.json", &serde_json::to_vec_pretty(&scored)?)?;
            crate::alphacode_security_core::research_session::write_private_atomic(
                &phase.root().join("hypotheses-all.json"),
                &serde_json::to_vec_pretty(state.research.investigation.leads())?,
            )?;
        }
        HuntPhase::Probe => {
            let mut lines = String::new();
            for cell in state.coverage.planned_cells() {
                if !matches!(
                    cell.state,
                    CellState::TestedHolds | CellState::TestedFails | CellState::Invalid
                ) {
                    continue;
                }
                if let Some(lead) = state
                    .research
                    .investigation
                    .leads()
                    .values()
                    .find(|lead| lead.asset == cell.surface && lead.category == cell.class)
                {
                    let valid = cell.state != CellState::Invalid;
                    let row = CoverageRow {
                        hypothesis_id: lead.id.clone(),
                        cell,
                        canary_before: valid,
                        canary_after: valid,
                    };
                    lines.push_str(&serde_json::to_string(&row)?);
                    lines.push('\n');
                }
            }
            if lines.is_empty() {
                lines.push('\n');
            }
            phase.write_artifact("coverage.jsonl", lines.as_bytes())?;
            let parked: Vec<_> = state.active_queue.iter().filter_map(|id| {
                let lead = &state.research.investigation.leads()[id];
                let plan = lead.research.plan.as_ref()?;
                state.controls.should_continue(&lead.asset, &lead.category).then(|| json!({"hypothesis_id":id,"parked":true,"attempts":state.dispatch_attempts.get(id).copied().unwrap_or(0),"attempts_max":plan.attempt_budget,"oracle":plan.success_oracle,"reopen_condition":plan.reopen_condition}))
            }).collect();
            crate::alphacode_security_core::research_session::write_private_atomic(
                &phase.root().join("parked.json"),
                &serde_json::to_vec_pretty(&parked)?,
            )?;
        }
        HuntPhase::Validate => {
            let mut results = Vec::new();
            let mut decisions = Vec::new();
            for finding in &state.research.findings {
                let decision = decide_hunt_finding(state, finding, Some(policy))?;
                let gates: [bool; 7] = decision
                    .validation
                    .gates
                    .iter()
                    .map(|gate| gate.passed)
                    .collect::<Vec<_>>()
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("validation engine must produce seven gates"))?;
                results.push(FindingValidation {
                    finding_id: finding.id.clone(),
                    gates,
                });
                decisions.push(decision);
            }
            phase.write_artifact("validation.json", &serde_json::to_vec_pretty(&results)?)?;
            // The full decision bundle (adversarial review, arbitration
            // verdict, severity assessment) rides alongside the gate
            // booleans, whose file shape other phases parse back.
            phase.write_artifact(
                "decisions.json",
                redact_for_export(state, &serde_json::to_string_pretty(&decisions)?).as_bytes(),
            )?;
        }
        HuntPhase::Chain => {
            let mut records = Vec::new();
            for finding in &state.research.findings {
                let edges: Vec<_> = state
                    .research
                    .investigation
                    .chain_transitions()
                    .iter()
                    .filter(|edge| edge.from == finding.id)
                    .collect();
                ensure!(
                    edges.len() == 1,
                    "finding {} requires exactly one independent impact edge",
                    finding.id
                );
                records.push(DemonstratedEdge {
                    finding_id: finding.id.clone(),
                    evidence_reference: edges[0]
                        .evidence
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(","),
                    demonstrated: true,
                });
            }
            phase.write_artifact("chains.json", &serde_json::to_vec_pretty(&records)?)?;
        }
        HuntPhase::Report => {
            let gaps = std::fs::read_to_string(phase.root().join("gaps.md"))?;
            let decision = crate::operator_handoff::submission_decision(state);
            let watermark = match decision["state"].as_str() {
                Some("approved") => "> Operator decision: **approved**.\n\n".to_string(),
                Some("rejected") => {
                    "> **DO NOT SUBMIT — operator decision: rejected.**\n\n".to_string()
                }
                _ => format!(
                    "> **DRAFT — OPERATOR DECISION PENDING — NOT SUBMISSION-READY.** {}\n\n",
                    decision["operator_action"].as_str().unwrap_or_default()
                ),
            };
            let mut report = format!(
                "# Engagement report\n\n{watermark}{}\n\n",
                state.research.objective
            );
            for finding in &state.research.findings {
                let decision = decide_hunt_finding(state, finding, Some(policy))?;
                ensure!(
                    decision.validation.overall_passed,
                    "finding validation failed"
                );
                // A finding the adversarial review successfully disproved
                // does not ship, however the gates scored it: surviving
                // scrutiny is the report's bar, not just passing gates.
                if let Some(review) = &decision.validation.adversarial_review {
                    ensure!(
                        !review.disproof_successful,
                        "finding {} failed adversarial review: {}",
                        finding.id,
                        review.verdict
                    );
                }
                ensure!(
                    finding.is_reportable(&state.exchanges),
                    "finding {} is not reportable against captured exchanges",
                    finding.id
                );
                // The reported severity is the assessed one — capped by
                // the evidence actually recorded — not the severity the
                // finding was filed with.
                let assessment = &decision.severity_assessment;
                // The engagement report leads with the structured
                // analysis and the quality review, not a raw JSON dump:
                // a reader should learn what was demonstrated, how the
                // severity was reached, and whether the report passed
                // review without parsing the finding record. The record
                // itself is preserved as a machine artifact alongside
                // the per-finding report.
                let analysis =
                    crate::alphacode_security_core::FindingAnalysis::build(finding, assessment);
                report.push_str(&format!(
                    "## {} ({})\n\nEndpoint: {}\n\n",
                    finding.title,
                    assessment.proposed.as_str(),
                    finding.endpoint.as_deref().unwrap_or("unknown")
                ));
                report.push_str(&format!("{}\n\n", analysis.headline()));
                report.push_str(&format!(
                    "Scope: {}.\n\n",
                    decision.scope_verification.label()
                ));
                report.push_str(&format!(
                    "Arbitration: {:?}\n\nSeverity rationale: {}\n\n",
                    decision.arbitration.final_verdict, assessment.rationale
                ));
                if !assessment.evidence_needed_for_higher.is_empty() {
                    report.push_str(&format!(
                        "Evidence needed for a higher severity: {}\n\n",
                        assessment.evidence_needed_for_higher.join("; ")
                    ));
                }
                let id = hex::encode(Sha256::digest(finding.id.as_bytes()));
                let evidence_and_logs = state
                    .proofs
                    .get(&finding.id)
                    .map(|proof| {
                        format!(
                            "Expected: {}\nObserved: {}",
                            proof.expected_behavior, proof.observed_behavior
                        )
                    })
                    .unwrap_or_default();
                let finding_report = crate::alphacode_security_core::FindingReport::from_finding(
                    finding,
                    "1",
                    assessment.clone(),
                    finding.title.clone(),
                    evidence_and_logs,
                );
                let review = crate::alphacode_security_core::ReportReview::review_report(
                    &finding_report,
                    &analysis,
                );
                report.push_str(&format!(
                    "Report quality review: {:?} ({} issue(s)). Full review in the \
                     per-finding report.\n\n",
                    review.readiness,
                    review.issues.len()
                ));
                let mut per_finding = finding_report.render_adaptive();
                per_finding.push_str(&review.render_markdown());
                let per_finding = redact_for_export(state, &per_finding);
                crate::alphacode_security_core::research_session::write_private_atomic(
                    &phase.root().join("findings").join(&id).join("report.md"),
                    per_finding.as_bytes(),
                )?;
                crate::alphacode_security_core::research_session::write_private_atomic(
                    &phase.root().join("findings").join(&id).join("finding.json"),
                    &serde_json::to_vec_pretty(finding)?,
                )?;
                crate::alphacode_security_core::research_session::write_private_atomic(
                    &phase
                        .root()
                        .join("findings")
                        .join(&id)
                        .join("analysis.json"),
                    &serde_json::to_vec_pretty(&analysis)?,
                )?;
            }
            report.push_str(&gaps);
            let report = redact_for_export(state, &report);
            phase.write_artifact("report.md", report.as_bytes())?;
        }
        _ => {}
    }
    Ok(())
}

/// Reserve named one-shot setup operations durably before dispatch. A failed
/// request remains uncertain; it is never silently retried after resume.
pub fn reserve_setup(session: &str, call: &str, input: &Value) -> Result<()> {
    let Some(mut url) = input["url"]
        .as_str()
        .and_then(|url| url::Url::parse(url).ok())
    else {
        return Ok(());
    };
    if matches!(
        input["method"].as_str().unwrap_or("GET"),
        "GET" | "HEAD" | "OPTIONS"
    ) || !url
        .path()
        .split('/')
        .any(|part| ["setup", "rotate", "reset"].contains(&part.to_ascii_lowercase().as_str()))
    {
        return Ok(());
    }
    if with_state_ref(session, |state| state.session_guard.is_some())?
        .is_none_or(|guarded| !guarded)
    {
        return Ok(());
    }
    url.set_query(None);
    url.set_fragment(None);
    let key = hex::encode(Sha256::digest(format!(
        "{}:{}:{}",
        input["session"],
        input["method"]
            .as_str()
            .unwrap_or("GET")
            .to_ascii_uppercase(),
        url
    )));
    update(session, |state| {
        ensure!(
            !state.setup_intents.contains_key(&key),
            "one-shot setup already attempted; reconcile saved secret/state instead of rotating it again"
        );
        state.setup_intents.insert(key, call.into());
        Ok(())
    })
}

/// Retention bound for recorded exchanges in the durable state.
/// The state file is rewritten whole on every transaction, so an
/// unbounded exchanges vec (each body retained up to 8 KiB) makes a
/// long hunt's per-call journaling cost grow linearly forever —
/// O(n²) write amplification over weeks. Past this bound the oldest
/// exchanges not referenced by a proof drain to an append-only
/// archive; proof-referenced exchanges are never drained, because
/// `is_reportable` cross-checks against them.
const MAX_RETAINED_EXCHANGES: usize = 500;

/// Receipts retained in state before finished ones drain to the
/// archive. The old behaviour hard-stopped the hunt at 10,000 calls
/// with no drain action; now the cap is a checkpoint, not a wall.
const MAX_RECEIPTS_BEFORE_DRAIN: usize = 10_000;
/// Newest finished receipts kept in state after a drain (recent
/// evidence ids stay resolvable for attach/classify).
const RECEIPTS_KEPT_AFTER_DRAIN: usize = 1_000;

pub(crate) fn call_id_hash(call: &str) -> String {
    hex::encode(Sha256::digest(call.as_bytes()))
}

/// Append JSON lines to an archive file under the hunt directory,
/// creating it owner-only. A torn final line is truncated before retry so it
/// cannot corrupt the next JSONL record. Receipt archive inserts are
/// idempotent by call ID; generic artifact archives remain append-only.
fn append_archive_lines(session: &str, name: &str, lines: &[String]) -> Result<()> {
    use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
    if lines.is_empty() {
        return Ok(());
    }
    let path = hunt_directory(session)?.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(&path)?;
    // A process can stop between writes and leave the final JSONL row torn.
    // Keep every complete newline-terminated row and discard only that tail
    // before retrying the append, so a valid next row cannot be glued to it.
    let mut end = file.seek(SeekFrom::End(0))?;
    if end > 0 {
        file.seek(SeekFrom::End(-1))?;
        let mut last = [0u8; 1];
        file.read_exact(&mut last)?;
        if last[0] != b'\n' {
            const SCAN_BYTES: u64 = 4096;
            let mut cursor = end;
            let mut found = None;
            while cursor > 0 && found.is_none() {
                let start = cursor.saturating_sub(SCAN_BYTES);
                let length = usize::try_from(cursor - start).unwrap_or(0);
                let mut chunk = vec![0; length];
                file.seek(SeekFrom::Start(start))?;
                file.read_exact(&mut chunk)?;
                found = chunk
                    .iter()
                    .rposition(|byte| *byte == b'\n')
                    .map(|offset| start + offset as u64 + 1);
                cursor = start;
            }
            end = found.unwrap_or(0);
            file.set_len(end)?;
        }
    }
    let receipt_archive = name == "receipts-archive.jsonl";
    // Large receipt drains must not perform one archive/index lookup per
    // incoming ID. On a fresh archive that pattern still reopens and scans an
    // ever-growing JSONL file for each line (quadratic I/O). For large batches,
    // scan the existing source archive once for the IDs in this batch. Small
    // appends retain the bucketed exact-ID lookup so ordinary recording remains
    // proportional to the one or two receipt IDs involved.
    const BATCH_DEDUP_THRESHOLD: usize = 128;
    let mut batch_ids = std::collections::HashSet::new();
    let existing_batch_ids = if receipt_archive && lines.len() > BATCH_DEDUP_THRESHOLD {
        use std::io::BufRead as _;
        let candidates: std::collections::HashSet<String> = lines
            .iter()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter_map(|record| {
                record
                    .get("call_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .collect();
        let mut existing = std::collections::HashSet::new();
        let archive = std::fs::File::open(&path)?;
        for line in std::io::BufReader::new(archive).lines() {
            let line = line?;
            let Ok(record) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if let Some(id) = record.get("call_id").and_then(Value::as_str)
                && candidates.contains(id)
            {
                existing.insert(id.to_owned());
            }
        }
        Some(existing)
    } else {
        None
    };
    file.seek(SeekFrom::End(0))?;
    for line in lines {
        if receipt_archive
            && let Some(id) = serde_json::from_str::<Value>(line).ok().and_then(|record| {
                record
                    .get("call_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
        {
            if !batch_ids.insert(id.clone()) {
                continue;
            }
            if let Some(existing) = &existing_batch_ids {
                if existing.contains(&id) {
                    continue;
                }
            } else if archived_receipt_exists(session, &id)? {
                continue;
            }
        }
        file.write_all(line.as_bytes())?;
        file.write_all(b"\n")?;
    }
    file.sync_data()?;
    Ok(())
}

/// One archive line's identity, parsed without building a `Value`
/// tree for the whole record. Unknown fields are skipped; a line
/// whose `call_id` is missing or not a string yields `None`/an
/// error and is skipped, exactly as the old `Value` scan skipped it.
#[derive(Deserialize)]
struct ArchiveCallId {
    #[serde(default)]
    call_id: Option<String>,
}

/// Look up an exact receipt ID in the append-only archive's bucketed hash
/// index. The bounded live state never treats a prefix/label as a receipt;
/// bucket lookup preserves archived-ID refusal without rewriting all IDs into
/// every engagement checkpoint.
///
/// When the index marker proves the index covers the archive's full
/// current length, a bucket miss is authoritative: this runs on
/// every tool call via `reserve`, and after the first drain every
/// new call ID misses, so scanning+parsing the whole archive per
/// miss was O(n²) over a long hunt. The archive scan below remains
/// the fallback whenever completeness cannot be proven (marker
/// missing/stale, torn tail, unreadable bucket).
pub(crate) fn archived_receipt_exists(session: &str, receipt_id: &str) -> Result<bool> {
    if receipt_id.is_empty() {
        return Ok(false);
    }
    if !hunt_directory(session)?
        .join("receipts-archive.jsonl")
        .is_file()
    {
        return Ok(false);
    }
    let hash = call_id_hash(receipt_id);
    let index_dir = hunt_directory(session)?.join("receipt-index");
    let index_complete = ensure_receipt_index(session, &index_dir)?;
    let bucket = index_dir.join(format!("{}.jsonl", &hash[..2]));
    use std::io::BufRead as _;
    let mut bucket_unreadable = false;
    match std::fs::File::open(&bucket) {
        Ok(file) => {
            for line in std::io::BufReader::new(file).lines() {
                match line {
                    Ok(line) if line == hash => return Ok(true),
                    Ok(_) => {}
                    Err(error) => {
                        bucket_unreadable = true;
                        crate::logging::warn(&format!(
                            "Receipt index bucket contains an unreadable line for session {session}: {error}"
                        ));
                    }
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            bucket_unreadable = true;
            crate::logging::warn(&format!(
                "Receipt index bucket unreadable for session {session}: {error}; checking the archive"
            ));
        }
    }
    if index_complete && !bucket_unreadable {
        return Ok(false);
    }

    // The archive is authoritative. A missing, stale, or damaged side index
    // must not turn a real archived receipt into an "unknown" ID or permit an
    // exact call ID to be replayed. This slower path runs only when the
    // index cannot prove completeness.
    let archive = hunt_directory(session)?.join("receipts-archive.jsonl");
    let file = match std::fs::File::open(archive) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    for line in std::io::BufReader::new(file).lines() {
        let line = line?;
        let Ok(record) = serde_json::from_str::<ArchiveCallId>(&line) else {
            continue;
        };
        if record.call_id.as_deref() != Some(receipt_id) {
            continue;
        }
        if let Err(error) = append_archive_lines(
            session,
            &format!("receipt-index/{}.jsonl", &hash[..2]),
            std::slice::from_ref(&hash),
        ) {
            crate::logging::warn(&format!(
                "Failed to repair archived receipt index for session {session}: {error:#}"
            ));
        }
        return Ok(true);
    }
    Ok(false)
}

/// Return archived receipts with exact runtime IDs for user/model recovery.
/// This reads the append-only source of truth and caps the response so very
/// long investigations do not inflate every tool reply.
pub(crate) fn archived_receipts(
    session: &str,
    id_filter: &str,
    offset: usize,
    limit: usize,
) -> Result<(Vec<Value>, usize)> {
    use std::io::BufRead as _;
    let limit = limit.min(100);
    let archive = hunt_directory(session)?.join("receipts-archive.jsonl");
    let needle = id_filter.trim();
    let mut total = 0usize;
    let mut page = Vec::with_capacity(limit.min(100));
    // Visit twice so an arbitrary deep page needs constant memory rather than
    // loading a months-long archive into the provider-facing request path.
    for pass in 0..2 {
        if pass == 1 && limit == 0 {
            return Ok((page, total));
        }
        let file = match std::fs::File::open(&archive) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok((Vec::new(), 0));
            }
            Err(error) => return Err(error.into()),
        };
        let mut rank = 0usize;
        for line in std::io::BufReader::new(file).lines() {
            let line = line?;
            let Ok(record) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let Some(id) = record.get("call_id").and_then(Value::as_str) else {
                continue;
            };
            if !needle.is_empty() && !id.contains(needle) {
                continue;
            }
            let Some(receipt) = record.get("receipt") else {
                continue;
            };
            if pass == 0 {
                total = total.saturating_add(1);
            } else {
                // Public order is newest first, while the archive is append-only.
                let newest_rank = total.saturating_sub(rank + 1);
                if (offset..offset.saturating_add(limit)).contains(&newest_rank) {
                    page.push(json!({
                        "receipt_id": id,
                        "tool": receipt.get("tool"),
                        "finished": receipt.get("finished").and_then(Value::as_bool).unwrap_or(false),
                        "failed": receipt.get("failed").and_then(Value::as_bool).unwrap_or(false),
                        "invalid_measurement": false,
                        "usable_as_evidence": false,
                        "archived": true,
                        "completed_at": receipt.get("completed_at"),
                        "sha256": receipt.get("sha256"),
                        "elapsed_ms": receipt.get("elapsed_ms"),
                    }));
                }
            }
            rank = rank.saturating_add(1);
        }
    }
    page.reverse();
    Ok((page, total))
}

/// A durable attached-evidence artifact may outlive its live runtime receipt.
/// Validate the ID against the authenticated session's exact archived call ID
/// before using the immutable artifact during resumed verification.
pub(crate) fn archived_receipt(session: &str, receipt_id: &str) -> Result<Option<CallReceipt>> {
    if !archived_receipt_exists(session, receipt_id)? {
        return Ok(None);
    }
    use std::io::BufRead as _;
    // Only the two fields this lookup needs; `receipt` stays a
    // `Value` so a malformed receipt on the matching line errors
    // exactly as the old full-record parse did, while non-matching
    // lines never build a value tree.
    #[derive(Deserialize)]
    struct ArchivedReceiptLine {
        #[serde(default)]
        call_id: Option<String>,
        #[serde(default)]
        receipt: Option<Value>,
    }
    let archive = hunt_directory(session)?.join("receipts-archive.jsonl");
    let file = std::fs::File::open(archive)?;
    for line in std::io::BufReader::new(file).lines() {
        let line = line?;
        let Ok(record) = serde_json::from_str::<ArchivedReceiptLine>(&line) else {
            continue;
        };
        if record.call_id.as_deref() != Some(receipt_id) {
            continue;
        }
        return record
            .receipt
            .map(serde_json::from_value)
            .transpose()
            .map_err(Into::into);
    }
    Ok(None)
}

/// Archive byte length the receipt index provably covers, from the
/// `receipt-index/complete` marker (`v2 <len>`). `None` for a
/// missing, legacy `v1`, or unparsable marker — all of which force
/// a rebuild, since none of them proves what the index contains.
fn receipt_index_covered_len(index_dir: &std::path::Path) -> Option<u64> {
    let marker = std::fs::read_to_string(index_dir.join("complete")).ok()?;
    marker
        .trim()
        .strip_prefix("v2 ")?
        .trim()
        .parse::<u64>()
        .ok()
}

fn write_receipt_index_marker(index_dir: &std::path::Path, covered_len: u64) -> Result<()> {
    std::fs::create_dir_all(index_dir)?;
    crate::alphacode_security_core::research_session::write_private_atomic(
        &index_dir.join("complete"),
        format!("v2 {covered_len}").as_bytes(),
    )?;
    Ok(())
}

fn receipt_archive_len(session: &str) -> Result<u64> {
    let archive = hunt_directory(session)?.join("receipts-archive.jsonl");
    match std::fs::metadata(&archive) {
        Ok(metadata) => Ok(metadata.len()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error.into()),
    }
}

/// Index archive lines in `[start, archive_len)` into the buckets.
/// Returns the offset just past the last complete (newline-
/// terminated) line indexed: a torn final line from an interrupted
/// append is left uncovered, so the marker never claims bytes the
/// next append will truncate away.
fn index_receipt_archive_range(session: &str, start: u64) -> Result<u64> {
    use std::io::{BufRead as _, Seek as _, SeekFrom};
    let archive = hunt_directory(session)?.join("receipts-archive.jsonl");
    let mut file = match std::fs::File::open(&archive) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error.into()),
    };
    file.seek(SeekFrom::Start(start))?;
    let mut reader = std::io::BufReader::new(file);
    let mut buckets = BTreeMap::<String, Vec<String>>::new();
    let mut covered_to = start;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 || !line.ends_with('\n') {
            break; // EOF, or a torn final line left uncovered.
        }
        covered_to += line.len() as u64;
        let Ok(record) = serde_json::from_str::<ArchiveCallId>(&line) else {
            continue;
        };
        if let Some(id) = record.call_id {
            let hash = call_id_hash(&id);
            buckets.entry(hash[..2].to_string()).or_default().push(hash);
        }
    }
    for (bucket, hashes) in buckets {
        append_archive_lines(session, &format!("receipt-index/{bucket}.jsonl"), &hashes)?;
    }
    Ok(covered_to)
}

/// Bring the bucketed exact-ID index up to date with the archive and
/// report whether it provably covers the archive's full current
/// length (the completeness proof `archived_receipt_exists` needs
/// to treat a bucket miss as authoritative).
///
/// - Marker covers the full length: nothing to do.
/// - Marker covers a prefix: index only the appended tail.
/// - Marker missing/legacy/invalid, or the archive shrank below the
///   covered length: rebuild from scratch (buckets cleared first,
///   so repeated rebuilds cannot accumulate duplicate hashes).
///
/// The marker is written last, so an interrupted rebuild or tail
/// index is safely repeated; duplicate bucket hashes from a repeat
/// are harmless.
fn ensure_receipt_index(session: &str, index_dir: &std::path::Path) -> Result<bool> {
    let archive_len = receipt_archive_len(session)?;
    match receipt_index_covered_len(index_dir) {
        Some(covered) if covered == archive_len => Ok(true),
        Some(covered) if covered < archive_len => {
            let covered_to = index_receipt_archive_range(session, covered)?;
            write_receipt_index_marker(index_dir, covered_to)?;
            Ok(covered_to == archive_len)
        }
        _ => {
            std::fs::create_dir_all(index_dir)?;
            if let Ok(entries) = std::fs::read_dir(index_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().is_some_and(|ext| ext == "jsonl") {
                        let _ = std::fs::remove_file(&path);
                    }
                }
            }
            let covered_to = index_receipt_archive_range(session, 0)?;
            write_receipt_index_marker(index_dir, covered_to)?;
            Ok(covered_to == archive_len)
        }
    }
}

/// Append drained IDs to the index buckets. The caller must have
/// run `ensure_receipt_index` against the pre-append archive and
/// updates the marker to the post-append archive length itself
/// (see `drain_receipts`); ensuring again here would tail-index the
/// just-appended lines and then duplicate every hash.
fn append_receipt_index(session: &str, ids: &[String]) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut buckets = BTreeMap::<String, Vec<String>>::new();
    for id in ids {
        let hash = call_id_hash(id);
        buckets.entry(hash[..2].to_string()).or_default().push(hash);
    }
    for (bucket, hashes) in buckets {
        append_archive_lines(session, &format!("receipt-index/{bucket}.jsonl"), &hashes)?;
    }
    Ok(())
}

/// Build the legacy hash view only for operations that audit many historical
/// references at once. It is never written back into the hot engagement state.
pub(crate) fn archived_receipt_hashes(session: &str) -> Result<std::collections::BTreeSet<String>> {
    let path = hunt_directory(session)?.join("receipts-archive.jsonl");
    let file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(std::collections::BTreeSet::new());
        }
        Err(error) => return Err(error.into()),
    };
    use std::io::BufRead as _;
    let mut hashes = std::collections::BTreeSet::new();
    for line in std::io::BufReader::new(file).lines() {
        let line = line?;
        let Ok(record) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(id) = record.get("call_id").and_then(Value::as_str) {
            hashes.insert(call_id_hash(id));
        }
    }
    Ok(hashes)
}

/// Drain oldest unreferenced exchanges past the retention bound.
/// Best-effort: an archive failure keeps every exchange in state
/// (and warns) rather than dropping evidence to save bytes.
fn compact_exchanges(session: &str, state: &mut EngagementRuntime) {
    if state.exchanges.len() <= MAX_RETAINED_EXCHANGES {
        return;
    }
    // Exchanges a proof references must stay: reportability is
    // cross-checked against observed exchanges, and draining the
    // proof's own exchange would un-report a proven finding.
    let mut protected: Vec<HttpExchange> = Vec::new();
    let mut collect = |proof: &ProofObject| {
        if let Some(exchange) = &proof.test_exchange {
            protected.push(exchange.clone());
        }
        if let Some(pair) = &proof.baseline {
            protected.push(pair.baseline.clone());
            protected.push(pair.treatment.clone());
        }
    };
    for proof in state.proofs.values() {
        collect(proof);
    }
    for finding in &state.research.findings {
        if let Some(proof) = &finding.proof {
            collect(proof);
        }
    }
    let excess = state.exchanges.len() - MAX_RETAINED_EXCHANGES;
    let mut drained: Vec<HttpExchange> = Vec::new();
    let mut kept: Vec<HttpExchange> = Vec::with_capacity(state.exchanges.len());
    let mut original_order = Vec::with_capacity(state.exchanges.len());
    for exchange in state.exchanges.drain(..) {
        if drained.len() < excess
            && !protected
                .iter()
                .any(|proof_exchange| proof_exchange.matches_observed(&exchange))
        {
            drained.push(exchange);
            original_order.push(true);
        } else {
            kept.push(exchange);
            original_order.push(false);
        }
    }
    if drained.is_empty() {
        state.exchanges = kept;
        return;
    }
    let lines = match drained
        .iter()
        .map(serde_json::to_string)
        .collect::<std::result::Result<Vec<_>, _>>()
    {
        Ok(lines) => lines,
        Err(error) => {
            crate::logging::warn(&format!(
                "exchange archive serialization failed, keeping all exchanges in state: {error}"
            ));
            state.exchanges = restore_exchange_order(original_order, drained, kept);
            return;
        }
    };
    match append_archive_lines(session, "exchanges-archive.jsonl", &lines) {
        Ok(()) => {
            state.archived_exchanges = state
                .archived_exchanges
                .saturating_add(drained.len() as u64);
            state.exchanges = kept;
        }
        Err(error) => {
            crate::logging::warn(&format!(
                "exchange archive failed, keeping all exchanges in state: {error}"
            ));
            state.exchanges = restore_exchange_order(original_order, drained, kept);
        }
    }
}

fn restore_exchange_order(
    original_order: Vec<bool>,
    drained: Vec<HttpExchange>,
    kept: Vec<HttpExchange>,
) -> Vec<HttpExchange> {
    let mut drained = drained.into_iter();
    let mut kept = kept.into_iter();
    let mut restored = Vec::with_capacity(original_order.len());
    for was_drained in original_order {
        let exchange = if was_drained {
            drained.next()
        } else {
            kept.next()
        };
        if let Some(exchange) = exchange {
            restored.push(exchange);
        }
    }
    restored
}

/// Drain finished receipts past the cap to the archive, keeping the
/// newest [`RECEIPTS_KEPT_AFTER_DRAIN`] and every unfinished
/// (indeterminate) receipt. Drained IDs stay in the append-only archive
/// and are checked there on exact-ID replay. Returns how many drained.
fn drain_receipts(session: &str, state: &mut EngagementRuntime) -> Result<usize> {
    let mut finished: Vec<(String, String)> = state
        .calls
        .iter()
        .filter(|(_, receipt)| receipt.finished)
        .map(|(id, receipt)| (receipt.completed_at.clone().unwrap_or_default(), id.clone()))
        .collect();
    if finished.len() <= RECEIPTS_KEPT_AFTER_DRAIN {
        return Ok(0);
    }
    finished.sort();
    let drain_count = finished.len() - RECEIPTS_KEPT_AFTER_DRAIN;
    let drain_ids: Vec<String> = finished[..drain_count]
        .iter()
        .map(|(_, id)| id.clone())
        .collect();
    let lines: Vec<String> = drain_ids
        .iter()
        .map(|id| {
            let receipt = state
                .calls
                .get(id)
                .context("receipt disappeared while preparing archive")?;
            serde_json::to_string(&json!({"call_id": id, "receipt": receipt}))
                .map_err(anyhow::Error::from)
        })
        .collect::<Result<_>>()?;
    // Initialize from the old archive before appending this batch; otherwise
    // a first-time index rebuild would index the just-appended IDs and then
    // append the same batch a second time.
    let index_dir = hunt_directory(session)?.join("receipt-index");
    ensure_receipt_index(session, &index_dir)?;
    append_archive_lines(session, "receipts-archive.jsonl", &lines)?;
    if let Err(error) = append_receipt_index(session, &drain_ids) {
        // Remove the marker: next lookup rebuilds the side index from the
        // append-only archive, including any lines committed just above.
        let marker = hunt_directory(session)?.join("receipt-index/complete");
        let _ = std::fs::remove_file(marker);
        return Err(error);
    }
    // The index now covers the whole archive (pre-append prefix via
    // ensure, this batch via append_receipt_index): record the new
    // covered length so bucket misses stay authoritative. A failed
    // marker write only leaves the stale prefix length behind, and
    // the next ensure tail-indexes the difference — warn, don't
    // fail a drain whose archive and index already committed.
    match receipt_archive_len(session)
        .and_then(|archive_len| write_receipt_index_marker(&index_dir, archive_len))
    {
        Ok(()) => {}
        Err(error) => crate::logging::warn(&format!(
            "receipt index marker update failed for session {session}: {error:#}"
        )),
    }
    for id in &drain_ids {
        state.calls.remove(id);
    }
    state.archived_receipts = state
        .archived_receipts
        .saturating_add(drain_ids.len() as u64);
    Ok(drain_ids.len())
}

/// Retention bounds for the remaining engagement-state collections
/// (audit C-6 residual). The checkpoint is rewritten whole on every
/// transaction, so any collection that only grows makes journaling
/// O(n) per call and O(n²) over a long hunt — the same write
/// amplification `MAX_RETAINED_EXCHANGES` bounds for exchanges.
///
/// Every bound follows the exchanges/receipts pattern: past the cap,
/// the excess drains to an append-only JSONL archive under the hunt
/// directory and only then leaves state. Nothing is silently dropped:
/// an archive or serialization failure keeps the collection whole and
/// warns. Records a live gate still keys on are never drained, even
/// when that leaves the collection above its cap (the same exception
/// proof-referenced exchanges already have):
///
/// * proofs keyed by a live lead, a recorded finding, a root-cause
///   candidate, or a retest stay — `finalize_finding`, `retest`,
///   `record_root`, and the report phase all resolve proofs by key;
/// * control records that are candidates (`control_bypassed` /
///   `finding`), terminal `control_works` budget closures, and
///   probe-convergence observations stay, as do converged probe
///   streaks — draining any of those would reopen a closed question
///   or a parked probe loop;
/// * DNS rows that are takeover candidates or carry an edge status
///   stay — they are the dangling-DNS evidence, not bulk inventory.
///
/// Draining triggers at cap + cap/4 (hysteresis) and drains back to
/// the cap, so a re-mined bundle or re-ingested DNS batch that
/// re-adds recently archived rows does not re-archive them on every
/// call. Archived counts live in `hunt/archive-counts.json`, a small
/// sidecar like the receipt index: new `EngagementRuntime` fields
/// would break every struct literal across the tree (see the
/// process-local registries note at the top of this file), and the
/// archive files themselves remain the retrievable record.
const MAX_RETAINED_PROOFS: usize = 500;
/// Discovered assets retained in state. Scanner discovery records up
/// to 2,000 assets per call, so without a total bound the asset map
/// (rewritten whole in every checkpoint) grows linearly with recon
/// volume. Past this cap the oldest unreferenced assets drain to
/// `assets-archive.jsonl`; assets a lead or relationship keys on, and
/// deliberately registered assets, never drain.
const MAX_RETAINED_ASSETS: usize = 10_000;
const MAX_RETAINED_CONTROL_RECORDS: usize = 5_000;
const MAX_RETAINED_PROBE_STREAKS: usize = 1_000;
const MAX_RETAINED_CONTROL_SPEND: usize = 5_000;
const MAX_RETAINED_DNS_OBSERVATIONS: usize = 2_000;
/// Per-set bundle caps. The inventory is passive leads (route shapes,
/// hosts, parameter names), and `summary` embeds it whole, so these
/// bound both checkpoint size and summary tokens.
const MAX_RETAINED_BUNDLE_ENDPOINTS: usize = 2_000;
const MAX_RETAINED_BUNDLE_HOSTS: usize = 1_000;
const MAX_RETAINED_BUNDLE_PARAMETERS: usize = 1_000;
const MAX_RETAINED_BUNDLE_FEATURE_FLAGS: usize = 500;
const MAX_RETAINED_BUNDLE_STATE_BEARING_VERBS: usize = 256;
const MAX_RETAINED_BUNDLE_PLACEHOLDER_ROUTES: usize = 1_000;

/// Length at which a collection capped at `cap` starts draining.
fn retention_trigger(cap: usize) -> usize {
    cap + (cap / 4).max(32)
}

/// Sidecar archive-counts cache entry: the sidecar stamp it was read at
/// plus the parsed counts (empty object when the file is missing/unreadable).
type ArchiveCountsCacheEntry = (Option<FileStamp>, Value);

/// Archived-record counts per collection, from the sidecar marker.
/// Missing or unreadable sidecar reads as empty: the JSONL archives
/// are the record, this is only the visible count.
static ARCHIVE_COUNTS_CACHE: LazyLock<Mutex<BTreeMap<String, ArchiveCountsCacheEntry>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

/// Controls shape recorded when a drain pass found nothing to
/// drain: control count, converged-surface count, serialized length.
type ControlsNoDrainShape = (usize, usize, usize);

/// Controls no-drain memo, keyed by session. Module-level (was a
/// function-local static) so `clear_session_caches` can drop a
/// closed session's entry; capped like the other session caches.
static NO_DRAIN_MEMO: LazyLock<Mutex<BTreeMap<String, ControlsNoDrainShape>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

fn archive_counts(session: &str) -> Value {
    let Ok(hunt) = hunt_directory(session) else {
        return json!({});
    };
    let path = hunt.join("archive-counts.json");
    // Cached behind the sidecar's file stamp: summary read and
    // re-parsed this file on every call. A drain bumps the file
    // (atomic write), so the stamp moves and the next read is
    // fresh; a missing file caches as empty until it appears.
    let stamp = file_stamp(&path);
    if let Ok(cache) = ARCHIVE_COUNTS_CACHE.lock()
        && let Some((cached_stamp, counts)) = cache.get(session)
        && *cached_stamp == stamp
    {
        return counts.clone();
    }
    let counts = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    if let Ok(mut cache) = ARCHIVE_COUNTS_CACHE.lock() {
        if cache.len() >= 256 {
            cache.clear();
        }
        cache.insert(session.to_string(), (stamp, counts.clone()));
    }
    counts
}

fn bump_archive_count(session: &str, collection: &str, drained: usize) {
    if drained == 0 {
        return;
    }
    let mut counts = archive_counts(session);
    let current = counts.get(collection).and_then(Value::as_u64).unwrap_or(0);
    counts[collection] = json!(current.saturating_add(drained as u64));
    let result = hunt_directory(session).and_then(|hunt| {
        crate::alphacode_security_core::research_session::write_private_atomic(
            &hunt.join("archive-counts.json"),
            &serde_json::to_vec(&counts)?,
        )
        .map_err(anyhow::Error::from)
    });
    if let Err(error) = result {
        crate::logging::warn(&format!(
            "archive count marker update failed for session {session}: {error:#}"
        ));
    }
}

/// Append drained records to their archive and bump the count marker.
/// Returns false (keeping the caller's collection whole) on failure.
fn drain_to_archive(session: &str, archive_name: &str, collection: &str, lines: &[String]) -> bool {
    if lines.is_empty() {
        return false;
    }
    match append_archive_lines(session, archive_name, lines) {
        Ok(()) => {
            bump_archive_count(session, collection, lines.len());
            true
        }
        Err(error) => {
            crate::logging::warn(&format!(
                "{collection} archive failed, keeping all records in state: {error}"
            ));
            false
        }
    }
}

/// Enforce every retention bound. Returns whether anything drained.
/// Each collection is independent and best-effort: one archive
/// failure never blocks the others or the transaction.
fn compact_state_collections(
    session: &str,
    state: &mut EngagementRuntime,
    force_controls_check: bool,
) -> bool {
    let exchanges_before = state.archived_exchanges;
    compact_exchanges(session, state);
    let mut drained = state.archived_exchanges != exchanges_before;
    drained |= compact_proofs(session, state);
    drained |= compact_assets(session, state);
    drained |= compact_controls(session, state, force_controls_check);
    drained |= compact_bundles(session, state);
    drained |= compact_dns(session, state);
    drained
}

/// Drain unreferenced proofs past the cap to `proofs-archive.jsonl`
/// (one `{"key", "proof"}` line each; retrievable via
/// [`archived_proof`]). Proof records carry no timestamp, so drain
/// order is key order — deterministic, and only ever applied to
/// proofs no live lead/finding/root-candidate/retest resolves by
/// key, so the choice of victim cannot un-prove anything.
fn compact_proofs(session: &str, state: &mut EngagementRuntime) -> bool {
    if state.proofs.len() <= retention_trigger(MAX_RETAINED_PROOFS) {
        return false;
    }
    let mut referenced: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    referenced.extend(
        state
            .research
            .investigation
            .leads()
            .keys()
            .map(String::as_str),
    );
    referenced.extend(state.research.findings.iter().map(|f| f.id.as_str()));
    referenced.extend(state.root_candidates.iter().map(|c| c.finding_id.as_str()));
    referenced.extend(state.retests.keys().map(String::as_str));
    let excess = state.proofs.len() - MAX_RETAINED_PROOFS;
    let drain_keys: Vec<String> = state
        .proofs
        .keys()
        .filter(|key| !referenced.contains(key.as_str()))
        .take(excess)
        .cloned()
        .collect();
    let lines: Vec<String> = match drain_keys
        .iter()
        .map(|key| {
            serde_json::to_string(&json!({"key": key, "proof": state.proofs[key]}))
                .map_err(anyhow::Error::from)
        })
        .collect::<Result<_>>()
    {
        Ok(lines) => lines,
        Err(error) => {
            crate::logging::warn(&format!(
                "proof archive serialization failed, keeping all proofs in state: {error}"
            ));
            return false;
        }
    };
    if !drain_to_archive(session, "proofs-archive.jsonl", "proofs", &lines) {
        return false;
    }
    for key in &drain_keys {
        state.proofs.remove(key);
    }
    true
}

/// Drain unreferenced discovered assets past the cap to
/// `assets-archive.jsonl` (one `{"key", "asset"}` line each, oldest
/// `last_seen` first). Assets a live lead or relationship keys on are
/// never drained — `check_integrity` and `propose` resolve them by
/// key — and neither are deliberately registered assets
/// (operator-task/hypothesis/coverage-gap sources): those are the
/// hunt's chosen surfaces, not recon bulk. `InvestigationIntelligence`
/// has no removal API, so this round-trips through its serde form —
/// the same representation the checkpoint persists, as `compact_controls`
/// does — and only assigns the rebuilt value after the archive append
/// succeeds and integrity re-checks clean.
fn compact_assets(session: &str, state: &mut EngagementRuntime) -> bool {
    let investigation = &state.research.investigation;
    if investigation.assets().len() <= retention_trigger(MAX_RETAINED_ASSETS) {
        return false;
    }
    let excess = investigation.assets().len() - MAX_RETAINED_ASSETS;
    let mut protected: std::collections::BTreeSet<&str> = investigation
        .leads()
        .values()
        .map(|lead| lead.asset.as_str())
        .collect();
    // Relationship endpoints are only visible in the serde form.
    let mut serialized = match serde_json::to_value(investigation) {
        Ok(Value::Object(map)) => map,
        _ => return false,
    };
    let relationship_keys: std::collections::BTreeSet<String> = serialized
        .get("relationships")
        .and_then(Value::as_array)
        .map(|edges| {
            edges
                .iter()
                .flat_map(|edge| ["from", "to"].into_iter().filter_map(|k| edge.get(k)))
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    protected.extend(relationship_keys.iter().map(String::as_str));

    let mut candidates: Vec<(&String, &str)> = investigation
        .assets()
        .iter()
        .filter(|(key, asset)| {
            !protected.contains(key.as_str())
                && !asset
                    .sources
                    .iter()
                    .any(|s| matches!(s.as_str(), "operator-task" | "hypothesis" | "coverage-gap"))
        })
        .map(|(key, asset)| (key, asset.last_seen.as_str()))
        .collect();
    candidates.sort_by(|a, b| a.1.cmp(b.1).then_with(|| a.0.cmp(b.0)));
    let drain_keys: Vec<String> = candidates
        .into_iter()
        .take(excess)
        .map(|(key, _)| key.clone())
        .collect();
    if drain_keys.is_empty() {
        return false;
    }
    let Some(Value::Object(assets)) = serialized.get_mut("assets") else {
        return false;
    };
    let mut lines: Vec<String> = Vec::with_capacity(drain_keys.len());
    for key in &drain_keys {
        let Some(asset) = assets.remove(key) else {
            return false;
        };
        match serde_json::to_string(&json!({"key": key, "asset": asset})) {
            Ok(line) => lines.push(line),
            Err(error) => {
                crate::logging::warn(&format!(
                    "asset archive serialization failed, keeping all assets in state: {error}"
                ));
                return false;
            }
        }
    }
    // Rebuild and integrity-check before archiving, so an archive
    // append is never followed by a failed assignment that would
    // re-archive the same assets on every later transaction.
    let rebuilt: crate::alphacode_security_core::investigation::InvestigationIntelligence =
        match serde_json::from_value(Value::Object(serialized)) {
            Ok(rebuilt) => rebuilt,
            Err(error) => {
                crate::logging::warn(&format!(
                    "asset drain rebuild failed, keeping all assets in state: {error}"
                ));
                return false;
            }
        };
    if let Err(error) = rebuilt.check_integrity() {
        crate::logging::warn(&format!(
            "asset drain would break investigation integrity ({error}), keeping all assets in state"
        ));
        return false;
    }
    if !drain_to_archive(session, "assets-archive.jsonl", "assets", &lines) {
        return false;
    }
    state.research.investigation = rebuilt;
    true
}

/// Retrieve a drained proof by its state key from
/// `proofs-archive.jsonl`. The last line for a key wins (a proof
/// re-recorded and re-drained supersedes its earlier archive line).
#[cfg(test)]
pub(crate) fn archived_proof(session: &str, key: &str) -> Result<Option<ProofObject>> {
    use std::io::BufRead as _;
    let archive = hunt_directory(session)?.join("proofs-archive.jsonl");
    let file = match std::fs::File::open(&archive) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut found = None;
    for line in std::io::BufReader::new(file).lines() {
        let Ok(record) = serde_json::from_str::<Value>(&line?) else {
            continue;
        };
        if record.get("key").and_then(Value::as_str) == Some(key) {
            found = record
                .get("proof")
                .and_then(|proof| serde_json::from_value(proof.clone()).ok());
        }
    }
    Ok(found)
}

/// Drain control-ledger bulk past its caps to
/// `controls-archive.jsonl`. `ControlLedger`'s maps are private with
/// no drain API, so this round-trips through its serde form — the
/// same representation the checkpoint persists — and only assigns
/// the rebuilt ledger after the archive append succeeds. Eligible
/// records are the weakest outcomes first (`invalid`, then
/// `observation`), oldest timestamp first within each; candidates,
/// `control_works` closures, and probe-convergence observations are
/// never drained. Converged probe streaks are never drained;
/// non-converged streaks drain lowest-streak first so the surfaces
/// closest to convergence keep their budget. Spend entries drain
/// with their record, plus spend-only entries past the spend cap.
fn compact_controls(session: &str, state: &mut EngagementRuntime, force_check: bool) -> bool {
    // Records are countable through the public API, but
    // non-converged probe streaks and spend entries are not, so the
    // gate is serialized size: below it no cap can be exceeded
    // (1,250 streaks or 6,250 spend entries serialize well past it),
    // and the checkpoint write already serializes this ledger whole
    // on every transaction, so the check is proportional to work
    // the transaction already does. A memo of the last no-drain
    // shape keeps a ledger full of protected records from paying
    // the round-trip on every call.
    // Sampling: records are countable cheaply, but streaks/spend
    // need the serialized form. Streaks only grow in `observe`,
    // after `reserve` increments `tool_calls`, so checking the
    // serialized size every 64 tool calls bounds overshoot without
    // serializing the ledger on every transaction once it is large.
    // Resume (`force_check`) and the records trigger always check.
    if !force_check
        && state.controls.len() <= retention_trigger(MAX_RETAINED_CONTROL_RECORDS)
        && !state.ledger.tool_calls.is_multiple_of(64)
    {
        return false;
    }
    const CONTROLS_SERIALIZED_GATE: usize = 128 * 1024;
    let serialized = match serde_json::to_vec(&state.controls) {
        Ok(serialized) => serialized,
        Err(_) => return false,
    };
    if serialized.len() <= CONTROLS_SERIALIZED_GATE {
        return false;
    }
    let shape = (
        state.controls.len(),
        state.controls.converged_surfaces().len(),
        serialized.len(),
    );
    if NO_DRAIN_MEMO
        .lock()
        .is_ok_and(|memo| memo.get(session) == Some(&shape))
    {
        return false;
    }
    let mut ledger = match serde_json::from_slice::<Value>(&serialized) {
        Ok(Value::Object(map)) => map,
        Ok(_) | Err(_) => return false,
    };
    let mut lines: Vec<String> = Vec::new();

    let spend_snapshot = ledger.get("spend").cloned().unwrap_or_else(|| json!({}));
    if let Some(Value::Object(records)) = ledger.get_mut("records")
        && records.len() > retention_trigger(MAX_RETAINED_CONTROL_RECORDS)
    {
        let mut eligible: Vec<(u8, String, String)> = records
            .iter()
            .filter_map(|(key, record)| {
                let outcome = record.get("outcome").and_then(Value::as_str)?;
                let class = record
                    .get("control_class")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if class == crate::alphacode_security_core::control_ledger::PROBE_CONVERGENCE_CLASS
                {
                    return None;
                }
                let strength = match outcome {
                    "invalid" => 0u8,
                    "observation" => 1,
                    // Candidates and control_works closures stay.
                    _ => return None,
                };
                let timestamp = record
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                Some((strength, timestamp, key.clone()))
            })
            .collect();
        eligible.sort();
        let excess = records.len() - MAX_RETAINED_CONTROL_RECORDS;
        let spend = &spend_snapshot;
        for (_, _, key) in eligible.into_iter().take(excess) {
            if let Some(record) = records.remove(&key) {
                lines.push(
                    json!({
                        "kind": "record",
                        "key": key,
                        "record": record,
                        "spend": spend.get(&key).cloned().unwrap_or(Value::Null),
                    })
                    .to_string(),
                );
            }
        }
    }
    // Spend for drained records leaves with them (archived in the lines
    // above); retained records keep their spend.
    if !lines.is_empty()
        && let Some(Value::Object(spend_map)) = ledger.get_mut("spend")
    {
        let drained_keys: std::collections::BTreeSet<String> = lines
            .iter()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter_map(|line| line.get("key").and_then(Value::as_str).map(str::to_owned))
            .collect();
        spend_map.retain(|key, _| !drained_keys.contains(key));
    }

    if let Some(Value::Object(streaks)) = ledger.get_mut("probe_streaks")
        && streaks.len() > retention_trigger(MAX_RETAINED_PROBE_STREAKS)
    {
        let mut eligible: Vec<(u64, u64, String)> = streaks
            .iter()
            .filter_map(|(surface, streak)| {
                if streak.get("converged").and_then(Value::as_bool) == Some(true) {
                    return None;
                }
                Some((
                    streak
                        .get("no_new_evidence_streak")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    streak.get("attempts").and_then(Value::as_u64).unwrap_or(0),
                    surface.clone(),
                ))
            })
            .collect();
        eligible.sort();
        let excess = streaks.len() - MAX_RETAINED_PROBE_STREAKS;
        for (_, _, surface) in eligible.into_iter().take(excess) {
            if let Some(streak) = streaks.remove(&surface) {
                lines.push(
                    json!({"kind": "probe_streak", "surface": surface, "streak": streak})
                        .to_string(),
                );
            }
        }
    }

    let retained_records: std::collections::BTreeSet<String> = ledger
        .get("records")
        .and_then(Value::as_object)
        .map(|records| records.keys().cloned().collect())
        .unwrap_or_default();
    if let Some(Value::Object(spend_map)) = ledger.get_mut("spend")
        && spend_map.len() > retention_trigger(MAX_RETAINED_CONTROL_SPEND)
    {
        let excess = spend_map.len() - MAX_RETAINED_CONTROL_SPEND;
        let drain_keys: Vec<String> = spend_map
            .keys()
            .filter(|key| !retained_records.contains(*key))
            .take(excess)
            .cloned()
            .collect();
        for key in drain_keys {
            if let Some(spend) = spend_map.remove(&key) {
                lines.push(json!({"kind": "spend", "key": key, "spend": spend}).to_string());
            }
        }
    }

    if lines.is_empty() {
        if let Ok(mut memo) = NO_DRAIN_MEMO.lock() {
            if memo.len() >= MAX_SESSION_REGISTRY_ENTRIES && !memo.contains_key(session) {
                memo.clear();
            }
            memo.insert(session.to_string(), shape);
        }
        return false;
    }
    let rebuilt: crate::alphacode_security_core::control_ledger::ControlLedger =
        match serde_json::from_value(Value::Object(ledger)) {
            Ok(rebuilt) => rebuilt,
            Err(error) => {
                crate::logging::warn(&format!(
                    "control ledger rebuild failed, keeping all records in state: {error}"
                ));
                return false;
            }
        };
    if !drain_to_archive(session, "controls-archive.jsonl", "controls", &lines) {
        return false;
    }
    state.controls = rebuilt;
    true
}

/// Drain bundle-inventory sets past their per-set caps to
/// `bundles-archive.jsonl` (one `{"field", "value"}` line each).
/// Sets carry no recency, so the lexicographically last values drain
/// and the retained prefix is deterministic; the archive plus the
/// count marker in `summary` keep the full inventory accounted for.
fn compact_bundles(session: &str, state: &mut EngagementRuntime) -> bool {
    let fields: [(&str, &std::collections::BTreeSet<String>, usize); 6] = [
        (
            "endpoints",
            &state.bundles.endpoints,
            MAX_RETAINED_BUNDLE_ENDPOINTS,
        ),
        ("hosts", &state.bundles.hosts, MAX_RETAINED_BUNDLE_HOSTS),
        (
            "parameters",
            &state.bundles.parameters,
            MAX_RETAINED_BUNDLE_PARAMETERS,
        ),
        (
            "feature_flags",
            &state.bundles.feature_flags,
            MAX_RETAINED_BUNDLE_FEATURE_FLAGS,
        ),
        (
            "state_bearing_verbs",
            &state.bundles.state_bearing_verbs,
            MAX_RETAINED_BUNDLE_STATE_BEARING_VERBS,
        ),
        (
            "placeholder_routes",
            &state.bundles.placeholder_routes,
            MAX_RETAINED_BUNDLE_PLACEHOLDER_ROUTES,
        ),
    ];
    let mut drained: Vec<(&str, Vec<String>)> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    for (field, set, cap) in fields {
        if set.len() <= retention_trigger(cap) {
            continue;
        }
        let excess = set.len() - cap;
        let values: Vec<String> = set.iter().rev().take(excess).cloned().collect();
        for value in &values {
            lines.push(json!({"field": field, "value": value}).to_string());
        }
        drained.push((field, values));
    }
    if !drain_to_archive(session, "bundles-archive.jsonl", "bundles", &lines) {
        return false;
    }
    for (field, values) in drained {
        let set = match field {
            "endpoints" => &mut state.bundles.endpoints,
            "hosts" => &mut state.bundles.hosts,
            "parameters" => &mut state.bundles.parameters,
            "feature_flags" => &mut state.bundles.feature_flags,
            "state_bearing_verbs" => &mut state.bundles.state_bearing_verbs,
            _ => &mut state.bundles.placeholder_routes,
        };
        for value in values {
            set.remove(&value);
        }
    }
    true
}

/// Drain oldest DNS observations past the cap to
/// `dns-archive.jsonl`. Vec order is insertion order (ingest updates
/// a known host in place), so the front is the oldest. Takeover
/// candidates and edge-status rows are protected evidence and stay
/// even above the cap.
fn compact_dns(session: &str, state: &mut EngagementRuntime) -> bool {
    if state.dns.len() <= retention_trigger(MAX_RETAINED_DNS_OBSERVATIONS) {
        return false;
    }
    let candidate_hosts: std::collections::BTreeSet<String> =
        crate::alphacode_security_core::dns_watch::candidates(&state.dns)
            .into_iter()
            .map(|candidate| candidate.host.to_ascii_lowercase())
            .collect();
    let excess = state.dns.len() - MAX_RETAINED_DNS_OBSERVATIONS;
    let mut drain_indexes: Vec<usize> = Vec::new();
    for (index, row) in state.dns.iter().enumerate() {
        if drain_indexes.len() >= excess {
            break;
        }
        if row.edge_status.is_none() && !candidate_hosts.contains(&row.host.to_ascii_lowercase()) {
            drain_indexes.push(index);
        }
    }
    let lines: Vec<String> = match drain_indexes
        .iter()
        .map(|index| serde_json::to_string(&state.dns[*index]).map_err(anyhow::Error::from))
        .collect::<Result<_>>()
    {
        Ok(lines) => lines,
        Err(error) => {
            crate::logging::warn(&format!(
                "dns archive serialization failed, keeping all observations in state: {error}"
            ));
            return false;
        }
    };
    if !drain_to_archive(session, "dns-archive.jsonl", "dns", &lines) {
        return false;
    }
    let drained: std::collections::BTreeSet<usize> = drain_indexes.into_iter().collect();
    let mut index = 0usize;
    state.dns.retain(|_| {
        let keep = !drained.contains(&index);
        index += 1;
        keep
    });
    true
}

/// Retrieve a drained DNS observation by host from
/// `dns-archive.jsonl` (last line for the host wins).
#[cfg(test)]
pub(crate) fn archived_dns_observation(
    session: &str,
    host: &str,
) -> Result<Option<crate::alphacode_security_core::dns_watch::DnsObservation>> {
    use std::io::BufRead as _;
    let archive = hunt_directory(session)?.join("dns-archive.jsonl");
    let file = match std::fs::File::open(&archive) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut found = None;
    for line in std::io::BufReader::new(file).lines() {
        let Ok(row) = serde_json::from_str::<
            crate::alphacode_security_core::dns_watch::DnsObservation,
        >(&line?) else {
            continue;
        };
        if row.host.eq_ignore_ascii_case(host) {
            found = Some(row);
        }
    }
    Ok(found)
}

/// Guarded sessions cannot bypass hypothesis dispatch with direct HTTP calls.
pub fn authorize_guarded_call(session: &str, call: &str, tool: &str, input: &Value) -> Result<()> {
    // Probe-loop convergence stop, guarded or not: a credential
    // surface that exhausted its no-new-evidence budget refuses
    // further submits until its reopen condition is met. The
    // reopen is mechanical, not prose — a lead for this host that
    // was Blocked and reopened on fresh evidence (the investigation
    // reopen gate requires previously unassociated evidence) clears
    // the convergence and unparks. Anything else is the same loop
    // asking for another cycle.
    let surfaces: Vec<String> = match tool {
        "httpflow" | "http" | "webfetch" => input["url"]
            .as_str()
            .and_then(|url| {
                credential_probe_surface(input["method"].as_str().unwrap_or("GET"), url)
            })
            .into_iter()
            .collect(),
        // GraphQL always POSTs; a mutation against a credential
        // surface is a submit like any other.
        "graphql" => input["url"]
            .as_str()
            .and_then(|url| credential_probe_surface("POST", url))
            .into_iter()
            .collect(),
        "bash" => input
            .get("command")
            .and_then(Value::as_str)
            .map(|command| {
                crate::tool::scope::shell_http_invocations(command)
                    .into_iter()
                    .filter_map(|invocation| {
                        credential_probe_surface(&invocation.method, &invocation.url)
                    })
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    // Project only what the checks below consume — converged
    // surfaces with their reopened leads, guard presence, and
    // whether this call carries a dispatched hypothesis id — so a
    // per-tool-call check never clones the whole checkpoint. The
    // snapshot semantics match the old full `read`: the
    // convergence-clearing `update`s below do not change the guard
    // or in-flight verdicts taken here.
    let Some((converged, guarded, dispatched)) = with_state_ref(session, |state| {
        use crate::alphacode_security_core::investigation::InvestigationStatus;
        let converged: Vec<(String, u32, u32, Vec<String>)> = surfaces
            .iter()
            .filter_map(|surface| {
                let streak = state.controls.probe_streak(surface)?;
                if !streak.converged {
                    return None;
                }
                let host = surface
                    .split_once(' ')
                    .and_then(|(_, url)| url::Url::parse(url).ok())
                    .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
                    .unwrap_or_default();
                let reopened: Vec<String> = state
                    .research
                    .investigation
                    .leads()
                    .values()
                    .filter(|lead| {
                        matches!(
                            lead.status,
                            InvestigationStatus::Hypothesized | InvestigationStatus::Investigating
                        ) && lead
                            .history
                            .iter()
                            .any(|step| step.from == InvestigationStatus::Blocked)
                            && url::Url::parse(&lead.asset)
                                .ok()
                                .and_then(|asset| asset.host_str().map(str::to_ascii_lowercase))
                                .is_some_and(|asset_host| asset_host == host)
                    })
                    .map(|lead| lead.id.clone())
                    .collect();
                Some((
                    surface.clone(),
                    streak.attempts,
                    streak.no_new_evidence_streak,
                    reopened,
                ))
            })
            .collect();
        let dispatched = state.in_flight.values().any(|experiment| {
            call == experiment
                || [
                    ":before:canary:0",
                    ":before:canary:1",
                    ":before:refresh",
                    ":after:canary:0",
                    ":after:canary:1",
                    ":after:refresh",
                ]
                .iter()
                .any(|suffix| call == format!("{experiment}{suffix}"))
        });
        (converged, state.session_guard.is_some(), dispatched)
    })?
    else {
        return Ok(());
    };
    for (surface, attempts, no_new_evidence_streak, reopened) in converged {
        if reopened.is_empty() {
            return Err(anyhow::anyhow!(
                "probe loop converged on {surface}: {attempts} attempts, last \
                 {no_new_evidence_streak} returned no new evidence, so further submits are \
                 refused. Record the lead as blocked with its prerequisite (an \
                 operator-supplied fixture that can complete this credential step) and \
                 reopen it on fresh evidence when that fixture is in hand; resubmitting \
                 codes is not evidence."
            ));
        }
        update(session, |state| {
            state.controls.clear_probe_convergence(&surface);
            for id in &reopened {
                unpark_lead(state, id);
            }
            Ok(())
        })?;
    }
    if guarded && tool == "browser" {
        ensure!(
            matches!(
                input["human_gate"].as_str(),
                Some("captcha" | "turnstile" | "mfa" | "sso")
            ),
            "guarded hunts quarantine browser use to explicit human-gated steps"
        );
        let action = input["action"].as_str().unwrap_or("");
        ensure!(
            matches!(
                crate::tool::normalize_browser_action(action),
                "open"
                    | "click"
                    | "type"
                    | "press"
                    | "screenshot"
                    | "get_content"
                    | "interactables"
                    | "wait"
            ),
            "general scripts and protocol commands are quarantined in guarded hunting"
        );
    }
    if !guarded {
        return Ok(());
    }
    // Hypothesis discipline covers every direct-HTTP path, not only
    // httpflow: guarded bash+curl (and the raw `http` tool and
    // webfetch) used to bypass dispatch entirely, so the guarded
    // hunt's oracle/attempt-budget accounting saw none of it.
    let direct_http = match tool {
        "httpflow" | "http" | "webfetch" | "graphql" | "ws" => true,
        // har replay re-sends a stored request; its local corpus
        // actions send nothing and stay available.
        "har" => input["action"]
            .as_str()
            .is_some_and(|action| action.trim().eq_ignore_ascii_case("replay")),
        "bash" => input
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(crate::tool::scope::shell_runs_network_program),
        _ => false,
    };
    if !direct_http {
        return Ok(());
    }
    ensure!(
        dispatched,
        "guarded engagement HTTP requests must carry a dispatched hypothesis id; use investigation execute"
    );
    Ok(())
}

/// Reserve before side effects. An interrupted receipt stays indeterminate on resume.
pub fn reserve(session: &str, call: &str, tool: &str) -> Result<bool> {
    reserve_impl(session, call, tool, &[], true).map(|(reserved, _)| reserved)
}

/// Reserve a dispatch receipt and record the call's mutating
/// fingerprints in the *same* engagement transaction, returning
/// `(reserved, duplicate_warning)`.
///
/// Dispatch used to pay two whole-state transactions before the
/// tool even ran — reserve, then duplicate-warning — each
/// rewriting the checkpoint and flushing the ledger under the
/// global transaction mutex. The fingerprint recording is pure
/// bookkeeping on the same state, so it folds into the reserve
/// closure: one write, one ledger flush, and the receipt and its
/// fingerprint become durable atomically (a crash between them
/// previously left a receipt whose mutation was never fingerprinted,
/// so the replay would not warn). Crash semantics are otherwise
/// unchanged: the receipt is still durable before the tool runs,
/// a failed transaction still refuses dispatch before any side
/// effect, and the warning is still warning-only.
pub fn reserve_with_duplicate_warning(
    session: &str,
    call: &str,
    tool: &str,
    input: &Value,
    allow_duplicate: bool,
) -> Result<(bool, Option<String>)> {
    // Canary/refresh diagnostic subcalls are exempt by call id:
    // they still reserve a receipt, they just never fingerprint.
    let requests = if call.contains(":before:") || call.contains(":after:") {
        Vec::new()
    } else {
        mutating_requests_from_call(tool, input)
    };
    reserve_impl(session, call, tool, &requests, allow_duplicate)
}

fn reserve_impl(
    session: &str,
    call: &str,
    tool: &str,
    requests: &[MutatingRequest],
    allow_duplicate: bool,
) -> Result<(bool, Option<String>)> {
    if tool == "investigation" || !engagement_exists(session)? {
        return Ok((false, None));
    }
    // Audited append-only: reserve touches receipts, the ledger
    // count, and mutating-request fingerprints — never evidence or
    // secret-bearing fields — so the mirror fold carries over.
    update_audited(session, |state| {
        ensure!(
            !state.calls.contains_key(call) && !archived_receipt_exists(session, call)?,
            "tool call already recorded or indeterminate; reconcile before replay"
        );
        if state.calls.len() >= MAX_RECEIPTS_BEFORE_DRAIN {
            // Checkpoint/drain instead of the old hard stop: finished
            // receipts archive out, the hunt continues. Only a state
            // full of *unfinished* receipts still refuses, because
            // those are indeterminate effects needing reconciliation.
            drain_receipts(session, state)?;
            ensure!(
                state.calls.len() < MAX_RECEIPTS_BEFORE_DRAIN,
                "engagement receipt limit reached with {} indeterminate receipts; \
                 reconcile them before continuing",
                state.calls.values().filter(|r| !r.finished).count()
            );
        }
        state.ledger.tool_calls = state.ledger.tool_calls.saturating_add(1);
        state.calls.insert(
            call.into(),
            CallReceipt {
                tool: tool.into(),
                finished: false,
                failed: false,
                sha256: None,
                elapsed_ms: 0,
                completed_at: None,
            },
        );
        let warning = record_mutating_requests(state, call, requests, allow_duplicate);
        Ok((true, warning))
    })
}

pub fn restore_scope(session: &str) -> Result<()> {
    // Expired instruction grants are never resurrected from the
    // checkpoint: renewal requires a fresh genuine instruction
    // (prompt assembly), not a resume.
    if let Ok(Some(state)) = read(session)
        && let Some(grant) = &state.scope_grant
        && crate::hunt_autonomy::grant_is_expired(grant, chrono::Utc::now().timestamp())
    {
        crate::tool::scope::clear_session_scope(session);
        let _ = update(session, |state| {
            state.policy = None;
            state.scope_grant = None;
            Ok(())
        });
        return Ok(());
    }
    if crate::tool::scope::session_scope_policy(session).is_none()
        && let Some(Some((policy, grant))) = with_state_ref(session, |state| {
            state
                .policy
                .clone()
                .map(|policy| (policy, state.scope_grant.clone()))
        })?
    {
        // Restore the grant record with the policy, so a resumed
        // hunt's findings still name who authorized the scope.
        match grant {
            Some(grant) => crate::tool::scope::set_session_scope_with_grant(session, policy, grant),
            None => crate::tool::scope::set_session_scope(session, Some(policy)),
        }
    }
    Ok(())
}

/// Last HTTP status line in shell output (`curl -i`/`-v`, wget
/// headers). `None` when the output carries no status — plain
/// `curl URL` prints only the body, and inventing a 200 would
/// fabricate evidence.
fn shell_output_status(output: &str) -> Option<u16> {
    let mut status = None;
    for line in output.lines() {
        let line = line.trim_start_matches(['<', ' ', '\t']);
        if let Some(rest) = line.strip_prefix("HTTP/")
            && let Some(code) = rest
                .split_whitespace()
                .nth(1)
                .and_then(|code| code.parse::<u16>().ok())
            && (100..600).contains(&code)
        {
            status = Some(code);
        }
    }
    status
}

/// `graphql` / `har replay` exchange from the tool's structured
/// JSON output, which carries the method/url/status actually sent
/// plus a body preview. Response headers are not returned by
/// either tool, so none are recorded — never invented. The
/// GraphQL request body is the call's own operation parameters
/// (headers excluded: they carry credentials); a replay's stored
/// body is unknown here and stays `None`.
fn hunt_net_exchange(tool: &str, input: &Value, output: &str) -> Option<HttpExchange> {
    let parsed: Value = serde_json::from_str(output.trim()).ok()?;
    let url = parsed["url"].as_str()?.to_string();
    if url::Url::parse(&url).is_err() {
        return None;
    }
    let status = parsed["status"]
        .as_u64()
        .and_then(|code| u16::try_from(code).ok())
        .filter(|code| *code == 0 || (100..600).contains(code))?;
    let action = input["action"]
        .as_str()
        .unwrap_or("unknown")
        .trim()
        .to_ascii_lowercase();
    let request_body = (tool == "graphql").then(|| {
        json!({
            "action": action,
            "query": input["query"],
            "variables": input["variables"],
            "field": input["field"],
            "args": input["args"],
            "count": input["count"],
        })
        .to_string()
    });
    Some(HttpExchange {
        method: parsed["method"]
            .as_str()
            .unwrap_or("POST")
            .trim()
            .to_ascii_uppercase(),
        url,
        request_body,
        status,
        response_headers: Vec::new(),
        response_body: parsed["body_preview"]
            .as_str()
            .filter(|body| !body.trim().is_empty())
            .map(|body| body.chars().take(8192).collect()),
        source_tool: format!("{tool}:{action}"),
        request_header_names: input_header_names(input),
    })
}

/// Exchanges recorded from one tool call's output, across every
/// path a hunt actually uses — httpflow (including race batches),
/// the raw `http` tool, the typed `probe` tool, webfetch, browser
/// session fetch/navigation,
/// and bash curl/wget (audit P4: the evidence
/// layer was blind to bash+curl, darkening every gate keyed on
/// exchanges). Bash exchanges are provenance-marked
/// `bash:curl`/`bash:wget` and lower-fidelity: status 0 means the
/// output carried no status line, never an assumed 200.
pub(crate) fn exchanges_from_call(tool: &str, input: &Value, output: &str) -> Vec<HttpExchange> {
    match tool {
        "httpflow" => {
            if input["action"].as_str() == Some("race") {
                return race_exchanges(input, output);
            }
            HttpExchange::parse_http_transcript(tool, input, output)
                .into_iter()
                .collect()
        }
        "http" => raw_http_exchange(input, output).into_iter().collect(),
        "probe" => probe_exchanges(input, output),
        "graphql" => hunt_net_exchange(tool, input, output).into_iter().collect(),
        "har" if input["action"].as_str() == Some("replay") => {
            hunt_net_exchange(tool, input, output).into_iter().collect()
        }
        "webfetch" => webfetch_exchange(input, output).into_iter().collect(),
        "browser" => browser_exchange(input, output).into_iter().collect(),
        "bash" => {
            let Some(command) = input.get("command").and_then(Value::as_str) else {
                return Vec::new();
            };
            let status = shell_output_status(output).unwrap_or(0);
            let body: String = output.chars().take(8192).collect();
            crate::tool::scope::shell_http_invocations(command)
                .into_iter()
                .map(|invocation| HttpExchange {
                    method: invocation.method,
                    url: invocation.url,
                    request_body: None,
                    status,
                    response_headers: Vec::new(),
                    response_body: if body.trim().is_empty() {
                        None
                    } else {
                        Some(body.clone())
                    },
                    source_tool: format!("bash:{}", invocation.program),
                    request_header_names: invocation.header_names,
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

/// URL argument under the spellings network tools accept.
fn input_url(input: &Value) -> Option<String> {
    ["url", "uri", "target", "href"]
        .iter()
        .find_map(|key| input.get(key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(str::to_string)
}

/// Request header *names* from an input `headers` object or
/// `[name, value]` pairs. Values are credentials, never retained.
fn input_header_names(input: &Value) -> Vec<String> {
    let mut names: Vec<String> = match &input["headers"] {
        Value::Object(map) => map.keys().cloned().collect(),
        Value::Array(pairs) => pairs
            .iter()
            .filter_map(|pair| pair.get(0).and_then(Value::as_str))
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    };
    names = names
        .iter()
        .map(|name| name.trim().to_ascii_lowercase())
        .filter(|name| !name.is_empty())
        .collect();
    names.sort();
    names.dedup();
    names
}

fn input_method(input: &Value) -> String {
    input["method"]
        .as_str()
        .unwrap_or("GET")
        .trim()
        .to_ascii_uppercase()
}

fn input_body_text(input: &Value) -> Option<String> {
    match &input["body"] {
        Value::String(body) if !body.is_empty() => Some(body.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

/// Host + query-free target for an unrecorded-call row. Query,
/// fragment and userinfo are dropped: they carry tokens, and the
/// row's job is naming what is missing, not reproducing the call.
fn target_parts(url: &str) -> (Option<String>, Option<String>) {
    match url::Url::parse(url) {
        Ok(parsed) => {
            let host = parsed.host_str().map(str::to_ascii_lowercase);
            let target = host.as_ref().map(|host| {
                let port = parsed
                    .port()
                    .map(|port| format!(":{port}"))
                    .unwrap_or_default();
                format!("{}://{host}{port}{}", parsed.scheme(), parsed.path())
            });
            (host, target)
        }
        Err(_) => (None, None),
    }
}

/// First literal http(s) URL in free text (interpreter code, a
/// browser eval script, scanner arguments), host + target only.
fn literal_url_parts(text: &str) -> (Option<String>, Option<String>) {
    for marker in ["https://", "http://"] {
        if let Some(start) = text.find(marker) {
            let rest = &text[start..];
            let end = rest
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, '"' | '\'' | '`' | ')' | ']' | '}' | '<' | ',')
                })
                .unwrap_or(rest.len());
            return target_parts(&rest[..end]);
        }
    }
    (None, None)
}

/// Record one unrecorded network call: counter plus the bounded
/// named list. The call receipt already anchors provenance
/// (tool, output hash, completion time) by `call_id`.
pub(crate) fn record_unrecorded(
    state: &mut EngagementRuntime,
    call: &str,
    tool: &str,
    host: Option<String>,
    target: Option<String>,
    reason: &str,
) {
    state.unrecorded_network_calls = state.unrecorded_network_calls.saturating_add(1);
    state.unrecorded_network.push(UnrecordedNetworkCall {
        call_id: call.to_string(),
        tool: tool.to_string(),
        host,
        target,
        at: chrono::Utc::now().to_rfc3339(),
        reason: reason.to_string(),
    });
    if state.unrecorded_network.len() > MAX_UNRECORDED_NETWORK_DETAIL {
        let excess = state.unrecorded_network.len() - MAX_UNRECORDED_NETWORK_DETAIL;
        state.unrecorded_network.drain(..excess);
    }
}

/// Scanner/recon binaries whose per-request traffic cannot be
/// reconstructed as exchanges from their output. Their output is
/// held as the call receipt (synthetic receipt: tool + output
/// hash + time) and any URLs in it are discovered as assets, but
/// the requests themselves are unrecorded — named, not silent.
/// `dnsx` is excluded: its output is ingested into DNS state.
/// Search/gmail-style tools are excluded: they contact a service,
/// not the target, so they are not target evidence.
const SCANNER_EVIDENCE_TOOLS: &[&str] = &[
    "subfinder",
    "amass",
    "assetfinder",
    "httpx",
    "httprobe",
    "katana",
    "gau",
    "waybackurls",
    "feroxbuster",
    "gospider",
    "nuclei",
    "nikto",
    "dalfox",
    "corsy",
    "crlfuzz",
    "sqlmap",
    "gobuster",
    "ffuf",
    "naabu",
    "nmap",
    "meg",
    "hakrawler",
    "cariddi",
    "kxss",
    "qsreplace",
    "gf",
    "recon_js",
    "ctf_web_recon",
    "scrapling",
    // Host-list / URL-list transforms: their output is discovered
    // assets (dnsx had a dead host-list branch below because it was
    // missing here, recording zero).
    "dnsx",
    "unfurl",
    "anew",
];

/// Whether a bash command runs an interpreter over a script file
/// or inline code naming a literal URL — network activity the
/// curl/wget parser cannot turn into an exchange. A bare local
/// script (`python3 solve.py`, no URL) is not counted: it may
/// never touch the network, and its flag captures already enter
/// via synthetic receipts.
fn bash_script_network_target(command: &str) -> Option<(Option<String>, Option<String>)> {
    let lower = command.to_ascii_lowercase();
    let interpreter = ["python", "node", "perl", "ruby", "php", "deno", "bun"]
        .iter()
        .any(|name| {
            lower
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-')
                .any(|word| {
                    word == *name
                        || word.starts_with(&format!("{name}3"))
                        || word == format!("{name}.exe")
                })
        });
    if !interpreter {
        return None;
    }
    let (host, target) = literal_url_parts(command);
    host.map(|host| (Some(host), target))
}

/// Classify a finished call whose exchanges came back empty:
/// `Some((host, target, reason))` when network activity happened
/// (or may have, on failure) without reaching the ledger, `None`
/// when the call was local/offline/cached. This is the coverage
/// audit in one place — every network path either records an
/// exchange in `exchanges_from_call` or is named here.
pub(crate) fn unrecorded_classification(
    tool: &str,
    input: &Value,
    output: &str,
    failed: bool,
) -> Option<(Option<String>, Option<String>, String)> {
    let url_parts = || {
        input_url(input)
            .map(|url| target_parts(&url))
            .unwrap_or((None, None))
    };
    match tool {
        "bash" => {
            let command = input.get("command").and_then(Value::as_str)?;
            if crate::tool::scope::shell_runs_network_program(command) {
                let (host, target) = literal_url_parts(command);
                let reason = if failed {
                    "bash network program failed; request outcome indeterminate and no exchange was recorded"
                } else if host.is_some() {
                    "bash network program (scanner/interpreter/dynamic request) produced no recordable exchange; output held as call receipt only"
                } else {
                    "bash network program with no statically-known destination (dynamic target, scanner list file, or interpreter code); no exchange could be recorded"
                };
                Some((host, target, reason.to_string()))
            } else if let Some((host, target)) = bash_script_network_target(command) {
                Some((
                    host,
                    target,
                    "interpreter script naming a literal target produced no recordable exchange; output held as call receipt only"
                        .to_string(),
                ))
            } else {
                None
            }
        }
        "httpflow" => {
            // Offline/session-local actions send nothing.
            match input["action"].as_str() {
                Some(
                    "compare_preview" | "clear_session" | "show_cookies" | "set_auth"
                    | "import_cookies",
                ) => None,
                _ => {
                    let (host, target) = url_parts();
                    Some((
                        host,
                        target,
                        if failed {
                            "httpflow call failed; request outcome indeterminate and no exchange was recorded"
                        } else {
                            "httpflow response could not be parsed into an exchange (compare_actors/get_csrf shapes); output held as call receipt only"
                        }
                        .to_string(),
                    ))
                }
            }
        }
        "probe" => {
            let (host, target) = url_parts();
            Some((
                host,
                target,
                if failed {
                    "probe call failed; request outcome indeterminate and no exchange was recorded"
                } else {
                    "probe output could not be parsed into exchanges; output held as call receipt only"
                }
                .to_string(),
            ))
        }
        "http" | "webfetch" => {
            // webfetch answers a known-dead GET from its run cache:
            // no request was sent, so nothing is unrecorded.
            if tool == "webfetch" && output.contains("answered from the run cache") {
                return None;
            }
            let (host, target) = url_parts();
            Some((
                host,
                target,
                if failed {
                    "direct HTTP call failed; request outcome indeterminate and no exchange was recorded"
                } else {
                    "direct HTTP response could not be parsed into an exchange; output held as call receipt only"
                }
                .to_string(),
            ))
        }
        "browser" => {
            let action =
                crate::tool::normalize_browser_action(input["action"].as_str().unwrap_or(""));
            match action {
                "fetch" => {
                    let (host, target) = url_parts();
                    Some((
                        host,
                        target,
                        if failed {
                            "browser session fetch failed; request outcome indeterminate and no exchange was recorded"
                        } else {
                            "browser session fetch response could not be parsed into an exchange; output held as call receipt only"
                        }
                        .to_string(),
                    ))
                }
                "eval" => {
                    // Hand-written fetch/XHR in page script: the
                    // request happened inside the page and no
                    // transcript exists. Named so the gap is
                    // visible; action='fetch' records properly.
                    let script = input["script"].as_str().unwrap_or("");
                    let lower = script.to_ascii_lowercase();
                    if lower.contains("fetch(")
                        || lower.contains("xmlhttprequest")
                        || lower.contains("navigator.sendbeacon")
                    {
                        let (host, target) = literal_url_parts(script);
                        Some((
                            host,
                            target,
                            "browser eval issued its own fetch/XHR; no exchange transcript exists (use browser action='fetch' for recorded session requests)"
                                .to_string(),
                        ))
                    } else {
                        None
                    }
                }
                "open" => {
                    // A navigation that produced no recordable
                    // exchange (no URL in input/output).
                    let (host, target) = url_parts();
                    host.map(|host| {
                        (
                            Some(host),
                            target,
                            "browser navigation produced no recordable exchange".to_string(),
                        )
                    })
                }
                // Click/type/press/screenshot/etc. are interactions,
                // not direct network calls; any requests the page
                // makes in response are not attributable here.
                _ => None,
            }
        }
        // Hunt-network tools: graphql/har-replay exchanges are
        // transcribed in `exchanges_from_call`, so reaching here
        // means the output shape defeated transcription (or the
        // call failed). ws frames have no HTTP exchange shape at
        // all. Either way the network activity is named, not
        // silent. Local har actions send nothing.
        "graphql" | "ws" => {
            let (host, target) = url_parts();
            Some((
                host,
                target,
                if failed {
                    format!(
                        "{tool} call failed; request outcome indeterminate and no exchange was recorded"
                    )
                } else if tool == "ws" {
                    "websocket session frames are not HTTP exchanges; output held as call receipt only"
                        .to_string()
                } else {
                    "graphql response could not be parsed into an exchange; output held as call receipt only"
                        .to_string()
                },
            ))
        }
        "har" => {
            if input["action"].as_str() != Some("replay") {
                return None;
            }
            let (host, target) = url_parts();
            Some((
                host,
                target,
                if failed {
                    "har replay failed; request outcome indeterminate and no exchange was recorded"
                        .to_string()
                } else {
                    "har replay response could not be parsed into an exchange; output held as call receipt only"
                        .to_string()
                },
            ))
        }
        _ if SCANNER_EVIDENCE_TOOLS.contains(&tool) => {
            let (host, target) = match url_parts() {
                (Some(host), target) => (Some(host), target),
                _ => literal_url_parts(&input.to_string()),
            };
            Some((
                host,
                target,
                if failed {
                    "scanner/recon binary failed; its requests (if any) are unrecorded and the outcome is indeterminate"
                } else {
                    "scanner/recon binary: per-request exchanges are not captured; output held as call receipt (synthetic receipt) and discovered URLs entered as assets"
                }
                .to_string(),
            ))
        }
        _ => None,
    }
}

/// Typed-probe exchanges: the tool returns structured JSON whose
/// `exchanges[]` already carries method/url/status/headers/body
/// preview per request, so recording is a faithful transcription
/// (Set-Cookie values arrive redacted from the tool). Provenance is
/// `probe:<action>`; a transport-failed probe request keeps its
/// status 0 rather than inventing a response.
fn probe_exchanges(input: &Value, output: &str) -> Vec<HttpExchange> {
    let Ok(parsed) = serde_json::from_str::<Value>(output.trim()) else {
        return Vec::new();
    };
    let action = parsed["action"]
        .as_str()
        .or_else(|| input["action"].as_str())
        .unwrap_or("unknown")
        .trim()
        .to_ascii_lowercase();
    let Some(exchanges) = parsed["exchanges"].as_array() else {
        return Vec::new();
    };
    exchanges
        .iter()
        .filter_map(|exchange| {
            let url = exchange["url"].as_str()?.to_string();
            if url::Url::parse(&url).is_err() {
                return None;
            }
            let headers = exchange["response_headers"]
                .as_array()
                .map(|pairs| {
                    pairs
                        .iter()
                        .filter_map(|pair| {
                            Some((
                                pair.get(0)?.as_str()?.to_ascii_lowercase(),
                                pair.get(1)?.as_str()?.to_string(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let request_header_names = exchange["request_header_names"]
                .as_array()
                .map(|names| {
                    names
                        .iter()
                        .filter_map(|name| name.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            Some(HttpExchange {
                method: exchange["method"]
                    .as_str()
                    .unwrap_or("GET")
                    .to_ascii_uppercase(),
                url,
                // The one probe that sends a body is the fixed
                // introspection query; reconstruct it exactly rather
                // than leaving the POST unexplained.
                request_body: (action == "graphql_introspect")
                    .then(|| "{\"query\":\"{__schema{queryType{name}}}\"}".to_string()),
                status: exchange["status"]
                    .as_u64()
                    .and_then(|code| u16::try_from(code).ok())
                    .filter(|code| *code == 0 || (100..600).contains(code))
                    .unwrap_or(0),
                response_headers: headers,
                response_body: exchange["body_preview"]
                    .as_str()
                    .filter(|body| !body.trim().is_empty())
                    .map(|body| body.chars().take(8192).collect()),
                source_tool: format!("probe:{action}"),
                request_header_names,
            })
        })
        .collect()
}

/// webfetch exchange from its rendered output: `Fetched <url>
/// (<size>KB, <lines> lines)` plus an `HTTP <status>` line only
/// for error statuses. A missing status line records status 0
/// (unknown), never an assumed 200 — same rule as bash+curl.
/// The run-cache answer sends no request and records nothing.
fn webfetch_exchange(input: &Value, output: &str) -> Option<HttpExchange> {
    if output.contains("answered from the run cache") {
        return None;
    }
    let first = output.lines().next()?;
    let rest = first.strip_prefix("Fetched ")?;
    let url = rest.split(" (").next()?.trim().to_string();
    if url::Url::parse(&url).is_err() {
        return None;
    }
    let status = output
        .lines()
        .take(6)
        .find_map(|line| {
            line.strip_prefix("HTTP ")
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|code| code.parse::<u16>().ok())
        })
        .filter(|code| (100..600).contains(code))
        .unwrap_or(0);
    let body = output
        .split_once("\n\n")
        .map(|(_, body)| body.chars().take(8192).collect::<String>())
        .filter(|body| !body.trim().is_empty());
    Some(HttpExchange {
        method: input_method(input),
        url,
        request_body: input_body_text(input),
        status,
        response_headers: Vec::new(),
        response_body: body,
        source_tool: "webfetch".to_string(),
        request_header_names: input_header_names(input),
    })
}

/// Browser exchange: action='fetch' returns the generated
/// session-fetch result as JSON `{status, url, headers, body}`
/// (plus a trailing `(type: object)` note); action='open' is a
/// navigation recorded at status 0 (the bridge reports load
/// state, not an HTTP status — never invent one).
fn browser_exchange(input: &Value, output: &str) -> Option<HttpExchange> {
    let action = crate::tool::normalize_browser_action(input["action"].as_str().unwrap_or(""));
    match action {
        "fetch" => {
            let trimmed = output.trim();
            let json_text = trimmed
                .strip_suffix("(type: object)")
                .map(str::trim_end)
                .unwrap_or(trimmed);
            let parsed: Value = serde_json::from_str(json_text).ok().or_else(|| {
                let start = json_text.find('{')?;
                let end = json_text.rfind('}')?;
                serde_json::from_str(&json_text[start..=end]).ok()
            })?;
            let status = u16::try_from(parsed["status"].as_u64()?).ok()?;
            let url = parsed["url"]
                .as_str()
                .map(str::to_string)
                .or_else(|| input_url(input))?;
            let headers = parsed["headers"]
                .as_object()
                .map(|map| {
                    map.iter()
                        .filter_map(|(name, value)| {
                            value
                                .as_str()
                                .map(|value| (name.to_ascii_lowercase(), value.to_string()))
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(HttpExchange {
                method: input_method(input),
                url,
                request_body: input_body_text(input),
                status,
                response_headers: headers,
                response_body: parsed["body"]
                    .as_str()
                    .filter(|body| !body.trim().is_empty())
                    .map(|body| body.chars().take(8192).collect()),
                source_tool: "browser:fetch".to_string(),
                request_header_names: input_header_names(input),
            })
        }
        "open" => {
            let url = output
                .lines()
                .find_map(|line| line.strip_prefix("url: "))
                .map(str::trim)
                .map(str::to_string)
                .or_else(|| input_url(input))?;
            if url::Url::parse(&url).is_err() {
                return None;
            }
            Some(HttpExchange {
                method: "GET".to_string(),
                url,
                request_body: None,
                status: 0,
                response_headers: Vec::new(),
                response_body: None,
                source_tool: "browser:open".to_string(),
                request_header_names: Vec::new(),
            })
        }
        _ => None,
    }
}

/// Park a hypothesis with its deferral reason and reopen trigger.
/// The `parked` timestamp map stays the queue-exclusion
/// authority; this also records why, so summary can surface the
/// exact reopen condition instead of a bare id.
pub(crate) fn park_lead(
    state: &mut EngagementRuntime,
    lead_id: &str,
    reason: &str,
    reopen_trigger: &str,
) {
    let now = chrono::Utc::now();
    state.parked.insert(lead_id.to_string(), now);
    state.parked_details.insert(
        lead_id.to_string(),
        ParkedHypothesis {
            parked_at: now.to_rfc3339(),
            reason: reason.to_string(),
            reopen_trigger: reopen_trigger.to_string(),
        },
    );
}

/// Clear a lead's parked state (both maps) on reopen/transition
/// back to an active status. Reopen used to leave the parked
/// stamp behind, so dispatch kept refusing a reopened lead.
pub(crate) fn unpark_lead(state: &mut EngagementRuntime, lead_id: &str) {
    state.parked.remove(lead_id);
    state.parked_details.remove(lead_id);
}

/// What would reopen a lead blocked for `blocker`, derived from
/// the blocker/category text. Deterministic keyword classes —
/// the same classes the reassessment queue watches for changes.
pub(crate) fn reopen_condition_for(blocker: &str, category: &str) -> String {
    let text = format!(
        "{} {}",
        blocker.to_ascii_lowercase(),
        category.to_ascii_lowercase()
    );
    if [
        "scope",
        "authoriz",
        "out of scope",
        "out-of-scope",
        "permission",
    ]
    .iter()
    .any(|marker| text.contains(marker))
    {
        "operator scope covering this asset is installed (investigation action=authorize or the operator channel), then reopen with a reason"
            .to_string()
    } else if [
        "credential",
        "account",
        "fixture",
        "session",
        "otp",
        "mfa",
        "totp",
        "login",
        "identity",
        "second owned",
        "verification code",
    ]
    .iter()
    .any(|marker| text.contains(marker))
    {
        "an operator-supplied credential fixture that can complete this step is in hand (configure_session / session headers), then reopen with a reason"
            .to_string()
    } else if [
        "oob",
        "out-of-band",
        "out of band",
        "blind",
        "callback",
        "listener",
        "ssrf",
        "xxe",
        "command_injection",
        "command injection",
    ]
    .iter()
    .any(|marker| text.contains(marker))
    {
        "an oob listener is started (oob action=start) and the target can route back to it, then reopen with a reason"
            .to_string()
    } else {
        "new evidence on this asset, a changed response from the surface, or the named prerequisite arriving; then reopen with a reason naming how the blocker cleared"
            .to_string()
    }
}

/// Blocked/parked leads whose blocker may have changed since
/// they were parked, plus leads with a research reassessment
/// already pending. Surfacing only: each entry names the trigger
/// and the reopen condition; nothing here dispatches a probe.
/// Triggers are read from durable state — installed scope,
/// credential fixtures in hand, an OOB listener/hit, and assets
/// on the same host seen after the lead was blocked.
pub(crate) fn reassessment_queue(state: &EngagementRuntime) -> Vec<Value> {
    use crate::alphacode_security_core::investigation::InvestigationStatus;
    let investigation = &state.research.investigation;
    let scope_installed = state.policy.is_some();
    let fixture_in_hand = state.session_guard.is_some() || !state.session_headers.is_empty();
    // Latest asset sighting per host, computed once: summary runs
    // on every status call and must not rescan assets per lead.
    let mut host_last_seen: BTreeMap<String, String> = BTreeMap::new();
    for asset in investigation.assets().values() {
        let host = target_parts(&asset.locator)
            .0
            .unwrap_or_else(|| asset.locator.to_ascii_lowercase());
        let entry = host_last_seen.entry(host).or_default();
        if asset.last_seen > *entry {
            *entry = asset.last_seen.clone();
        }
    }
    let mut queue = Vec::new();
    for lead in investigation.leads().values() {
        let blocker = lead.blocker.clone().unwrap_or_default();
        let parked = state.parked.get(&lead.id);
        let detail = state.parked_details.get(&lead.id);
        let watch_text = format!(
            "{} {} {}",
            blocker.to_ascii_lowercase(),
            lead.category.to_ascii_lowercase(),
            detail
                .map(|detail| detail.reopen_trigger.to_ascii_lowercase())
                .unwrap_or_default()
        );
        let mut triggers: Vec<&str> = Vec::new();
        if lead.research.reassessment_pending() {
            triggers.push("research_reassessment_pending");
        }
        let blocked_or_parked = matches!(
            lead.status,
            InvestigationStatus::Blocked
                | InvestigationStatus::Paused
                | InvestigationStatus::Inconclusive
        ) || parked.is_some();
        if blocked_or_parked {
            if scope_installed
                && [
                    "scope",
                    "authoriz",
                    "out of scope",
                    "out-of-scope",
                    "permission",
                ]
                .iter()
                .any(|marker| watch_text.contains(marker))
            {
                triggers.push("scope_installed");
            }
            if fixture_in_hand
                && [
                    "credential",
                    "account",
                    "fixture",
                    "session",
                    "otp",
                    "mfa",
                    "totp",
                    "login",
                    "identity",
                    "second owned",
                    "verification code",
                ]
                .iter()
                .any(|marker| watch_text.contains(marker))
            {
                triggers.push("credential_fixture_available");
            }
            if state.oob_listener_started_at.is_some()
                && [
                    "oob",
                    "out-of-band",
                    "out of band",
                    "blind",
                    "callback",
                    "listener",
                    "ssrf",
                    "xxe",
                    "command_injection",
                    "command injection",
                ]
                .iter()
                .any(|marker| watch_text.contains(marker))
            {
                triggers.push(if state.oob_last_hit_at.is_some() {
                    "oob_listener_started_and_hit_recorded"
                } else {
                    "oob_listener_started"
                });
            }
            // New evidence on the same host since the block: an
            // asset locator on this host seen after the blocked
            // transition (or after parking). Exchange recording
            // discovers the exchange URL, so fresh traffic on the
            // host moves last_seen.
            let blocked_at = lead
                .history
                .iter()
                .rev()
                .find(|transition| transition.to == InvestigationStatus::Blocked)
                .map(|transition| transition.at.clone())
                .or_else(|| parked.map(|at| at.to_rfc3339()));
            if let Some(blocked_at) = blocked_at {
                let lead_host = target_parts(&lead.asset)
                    .0
                    .unwrap_or_else(|| lead.asset.to_ascii_lowercase());
                let fresh = host_last_seen
                    .get(&lead_host)
                    .is_some_and(|last_seen| last_seen > &blocked_at);
                if fresh {
                    triggers.push("new_evidence_on_same_asset");
                }
            }
        }
        if triggers.is_empty() {
            continue;
        }
        queue.push(json!({
            "lead_id": lead.id,
            "asset": lead.asset,
            "category": lead.category,
            "status": lead.status.as_str(),
            "parked": parked.is_some(),
            "blocker": lead.blocker,
            "triggers": triggers,
            "reopen_condition": detail
                .map(|detail| detail.reopen_trigger.clone())
                .unwrap_or_else(|| reopen_condition_for(&blocker, &lead.category)),
            "action": "reassess this lead before new probes: if the blocker cleared, investigation action=reopen with a reason naming how, then plan/execute; if it has not, keep it blocked with the prerequisite recorded. No probe is auto-executed.",
        }));
    }
    queue
}

/// Parked hypotheses as named deferrals (reason + reopen
/// trigger), merging the timestamp map with recorded details.
/// Leads parked before details existed get the reason from their
/// blocker and a derived reopen condition.
fn parked_hypotheses_view(state: &EngagementRuntime) -> Vec<Value> {
    state
        .parked
        .iter()
        .map(|(lead_id, parked_at)| {
            let lead = state.research.investigation.leads().get(lead_id);
            let detail = state.parked_details.get(lead_id);
            json!({
                "lead_id": lead_id,
                "asset": lead.map(|lead| lead.asset.clone()),
                "category": lead.map(|lead| lead.category.clone()),
                "status": lead.map(|lead| lead.status.as_str()),
                "parked_at": detail
                    .map(|detail| detail.parked_at.clone())
                    .unwrap_or_else(|| parked_at.to_rfc3339()),
                "reason": detail
                    .map(|detail| detail.reason.clone())
                    .or_else(|| lead.and_then(|lead| lead.blocker.clone()))
                    .unwrap_or_else(|| "parked without a recorded reason (older checkpoint or queue rotation)".to_string()),
                "reopen_trigger": detail
                    .map(|detail| detail.reopen_trigger.clone())
                    .unwrap_or_else(|| {
                        reopen_condition_for(
                            lead.and_then(|lead| lead.blocker.as_deref()).unwrap_or(""),
                            lead.map(|lead| lead.category.as_str()).unwrap_or(""),
                        )
                    }),
            })
        })
        .collect()
}

/// One mutating request a tool call would fire, fingerprinted
/// for duplicate side-effect detection. Identity label (session/
/// actor name, never a credential value) and header names are
/// part of the fingerprint: the same mutation as a different
/// owned actor is a differential, not a duplicate.
struct MutatingRequest {
    fingerprint: String,
    method: String,
    scheme: String,
    host: String,
    path: String,
    body_sha256: String,
}

fn mutating_request(
    method: &str,
    url: &str,
    body_sha256: &str,
    identity: &str,
    header_names: &[String],
) -> Option<MutatingRequest> {
    let method = method.trim().to_ascii_uppercase();
    if !matches!(method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE") {
        return None;
    }
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let mut hasher = Sha256::new();
    hasher.update(method.as_bytes());
    hasher.update(b"\0");
    hasher.update(host.as_bytes());
    hasher.update(b"\0");
    hasher.update(parsed.path().as_bytes());
    hasher.update(b"\0");
    // The query can carry mutation parameters; it is hashed into
    // the fingerprint but never stored (it also carries tokens).
    hasher.update(parsed.query().unwrap_or("").as_bytes());
    hasher.update(b"\0");
    hasher.update(body_sha256.as_bytes());
    hasher.update(b"\0");
    hasher.update(identity.as_bytes());
    hasher.update(b"\0");
    hasher.update(header_names.join(",").as_bytes());
    Some(MutatingRequest {
        fingerprint: hex::encode(hasher.finalize()),
        method,
        scheme: parsed.scheme().to_string(),
        host,
        path: parsed.path().to_string(),
        body_sha256: body_sha256.to_string(),
    })
}

fn body_sha256_of(input: &Value) -> String {
    let body = match &input["body"] {
        Value::String(body) => body.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    // GraphQL mutations ride in query/variables, not body.
    let graphql = match (&input["query"], &input["variables"]) {
        (Value::Null, Value::Null) => String::new(),
        (query, variables) => format!("{query}\0{variables}"),
    };
    let multipart = match &input["multipart"] {
        Value::Null => String::new(),
        other => other.to_string(),
    };
    hex::encode(Sha256::digest(
        format!("{body}\0{graphql}\0{multipart}").as_bytes(),
    ))
}

/// Mutating requests one tool call would fire, across the direct
/// HTTP paths. Read-only methods are exempt. Race/compare calls
/// fingerprint once per call (their internal repeats are the
/// technique, not an accident); a repeated identical race call
/// still warns. Scanner binaries are excluded: their mutation
/// surface is the tool's own bounded run, already receipted.
fn mutating_requests_from_call(tool: &str, input: &Value) -> Vec<MutatingRequest> {
    let identity = ["session", "actor", "actor_a", "identity"]
        .iter()
        .find_map(|key| input.get(key).and_then(Value::as_str))
        .unwrap_or("")
        .to_string();
    match tool {
        "httpflow" => {
            match input["action"].as_str() {
                Some(
                    "compare_preview" | "clear_session" | "show_cookies" | "set_auth"
                    | "import_cookies" | "get_csrf",
                ) => Vec::new(),
                _ => input_url(input)
                    .and_then(|url| {
                        // GraphQL is a POST mutation even when the
                        // caller left method unset.
                        let method = if input["action"].as_str() == Some("graphql")
                            && input["method"].as_str().is_none()
                        {
                            "POST".to_string()
                        } else {
                            input_method(input)
                        };
                        mutating_request(
                            &method,
                            &url,
                            &body_sha256_of(input),
                            &identity,
                            &input_header_names(input),
                        )
                    })
                    .into_iter()
                    .collect(),
            }
        }
        "http" | "webfetch" => input_url(input)
            .and_then(|url| {
                mutating_request(
                    &input_method(input),
                    &url,
                    &body_sha256_of(input),
                    &identity,
                    &input_header_names(input),
                )
            })
            .into_iter()
            .collect(),
        // GraphQL always POSTs. The fingerprint body covers the
        // operation parameters (batch/alias shapes included), not
        // just query/variables. har replay's method/body live in
        // the stored entry and ws frames are not HTTP mutations,
        // so neither fingerprints here.
        "graphql" => input_url(input)
            .and_then(|url| {
                let body = hex::encode(Sha256::digest(
                    json!({
                        "action": input["action"],
                        "query": input["query"],
                        "variables": input["variables"],
                        "field": input["field"],
                        "args": input["args"],
                        "count": input["count"],
                    })
                    .to_string()
                    .as_bytes(),
                ));
                mutating_request("POST", &url, &body, &identity, &input_header_names(input))
            })
            .into_iter()
            .collect(),
        "browser" => {
            if crate::tool::normalize_browser_action(input["action"].as_str().unwrap_or(""))
                != "fetch"
            {
                return Vec::new();
            }
            input_url(input)
                .and_then(|url| {
                    mutating_request(
                        &input_method(input),
                        &url,
                        &body_sha256_of(input),
                        &identity,
                        &input_header_names(input),
                    )
                })
                .into_iter()
                .collect()
        }
        "bash" => input
            .get("command")
            .and_then(Value::as_str)
            .map(|command| {
                crate::tool::scope::shell_http_invocations(command)
                    .into_iter()
                    .filter_map(|invocation| {
                        mutating_request(
                            &invocation.method,
                            &invocation.url,
                            invocation.body_sha256.as_deref().unwrap_or(""),
                            "",
                            &invocation.header_names,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Duplicate side-effect guard, called at dispatch after scope/
/// authorization and receipt reservation, before the tool runs.
/// Records each mutating fingerprint; when one was already fired
/// in this engagement, returns a warning naming the prior
/// receipt instead of silently re-firing — and the call still
/// runs (warning-only). Blocking is unsafe here: races,
/// control/treatment pairs, retests, proof reproduction and
/// session refresh are legitimate identical mutations, and the
/// fingerprint cannot see credential values, so two actors
/// sharing a session label would collide. The explicit override
/// (`allow_duplicate_mutation: true` in the tool input, stripped
/// by the registry before dispatch) silences the warning for a
/// deliberate repeat; the firing is still recorded.
/// Canary/refresh diagnostic subcalls are exempt by call id.
pub fn mutating_duplicate_warning(
    session: &str,
    call: &str,
    tool: &str,
    input: &Value,
    allow_duplicate: bool,
) -> Option<String> {
    if call.contains(":before:") || call.contains(":after:") {
        return None;
    }
    let requests = mutating_requests_from_call(tool, input);
    if requests.is_empty() || !engagement_exists(session).unwrap_or(false) {
        return None;
    }
    // Standalone entry (tests, non-dispatch callers). Dispatch
    // folds this recording into the reserve transaction via
    // `reserve_with_duplicate_warning` and never pays this second
    // whole-state write.
    let warning = update(session, |state| {
        Ok(record_mutating_requests(
            state,
            call,
            &requests,
            allow_duplicate,
        ))
    });
    match warning {
        Ok(warning) => warning,
        Err(error) => {
            // The guard must never block the call it annotates.
            crate::logging::warn(&format!(
                "duplicate-mutation guard skipped for session {session}: {error}"
            ));
            None
        }
    }
}

/// Record mutating fingerprints on `state` and return the
/// duplicate warning, if any prior firing exists. Infallible
/// bookkeeping: safe to run inside another transaction's closure
/// (the reserve fold) without adding a failure mode to it.
fn record_mutating_requests(
    state: &mut EngagementRuntime,
    call: &str,
    requests: &[MutatingRequest],
    allow_duplicate: bool,
) -> Option<String> {
    if requests.is_empty() {
        return None;
    }
    let now = chrono::Utc::now().to_rfc3339();
    let mut warnings = Vec::new();
    for request in requests {
        match state.mutating_requests.get_mut(&request.fingerprint) {
            Some(prior) => {
                prior.count = prior.count.saturating_add(1);
                if !allow_duplicate {
                    warnings.push(format!(
                        "duplicate mutating request: {} {}://{}{} (body sha256 {}) was already fired {} time(s) in this engagement, first as receipt `{}` at {}, most recently as receipt `{}` at {}. This call will still run — identical mutations are legitimate for races, control/treatment pairs, retests and proof reproduction — but if the repeat was not deliberate, stop and reconcile against the prior receipt instead of re-firing. To silence this for a deliberate repeat, add \"allow_duplicate_mutation\": true to the tool input.",
                        request.method,
                        request.scheme,
                        request.host,
                        request.path,
                        &request.body_sha256[..request.body_sha256.len().min(12)],
                        prior.count - 1,
                        prior.first_call_id,
                        prior.first_at,
                        prior.last_call_id,
                        prior.last_at,
                    ));
                }
                prior.last_call_id = call.to_string();
                prior.last_at = now.clone();
            }
            None => {
                state.mutating_requests.insert(
                    request.fingerprint.clone(),
                    MutatingRequestRecord {
                        method: request.method.clone(),
                        host: request.host.clone(),
                        path: request.path.clone(),
                        body_sha256: request.body_sha256.clone(),
                        first_call_id: call.to_string(),
                        last_call_id: call.to_string(),
                        first_at: now.clone(),
                        last_at: now.clone(),
                        count: 1,
                    },
                );
            }
        }
    }
    while state.mutating_requests.len() > MAX_MUTATING_REQUEST_FINGERPRINTS {
        let oldest = state
            .mutating_requests
            .iter()
            .min_by(|a, b| a.1.last_at.cmp(&b.1.last_at))
            .map(|(fingerprint, _)| fingerprint.clone());
        match oldest {
            Some(fingerprint) => {
                state.mutating_requests.remove(&fingerprint);
            }
            None => break,
        }
    }
    (!warnings.is_empty()).then(|| warnings.join("\n"))
}

/// The raw `http` tool reports JSON; rebuild its exchange from the
/// input (request side) and that JSON (status/headers/body).
fn raw_http_exchange(input: &Value, output: &str) -> Option<HttpExchange> {
    let parsed: Value = serde_json::from_str(output).ok()?;
    let status = u16::try_from(parsed["status"].as_u64()?).ok()?;
    let url = input["url"].as_str()?.to_string();
    let headers = parsed["headers"]
        .as_array()
        .map(|pairs| {
            pairs
                .iter()
                .filter_map(|pair| {
                    let name = pair.get(0)?.as_str()?.to_ascii_lowercase();
                    let value = pair.get(1)?.as_str()?.to_string();
                    Some((name, value))
                })
                .collect()
        })
        .unwrap_or_default();
    let header_names = input["headers"]
        .as_array()
        .map(|pairs| {
            let mut names: Vec<String> = pairs
                .iter()
                .filter_map(|pair| pair.get(0)?.as_str())
                .map(|name| name.trim().to_ascii_lowercase())
                .filter(|name| !name.is_empty())
                .collect();
            names.sort();
            names.dedup();
            names
        })
        .unwrap_or_default();
    Some(HttpExchange {
        method: input["method"]
            .as_str()
            .unwrap_or("GET")
            .trim()
            .to_ascii_uppercase(),
        url,
        request_body: input["body"].as_str().map(str::to_string),
        status,
        response_headers: headers,
        response_body: parsed["body"]
            .as_str()
            .filter(|body| !body.trim().is_empty())
            .map(|body| body.chars().take(8192).collect()),
        source_tool: "http".to_string(),
        request_header_names: header_names,
    })
}

/// One exchange per response of an httpflow race batch, so a
/// double-spend's per-response evidence enters the same ledger as
/// every other exchange instead of living only in tool output.
fn race_exchanges(input: &Value, output: &str) -> Vec<HttpExchange> {
    let Ok(parsed) = serde_json::from_str::<Value>(output) else {
        return Vec::new();
    };
    let Some(url) = input["url"].as_str() else {
        return Vec::new();
    };
    let method = input["method"]
        .as_str()
        .unwrap_or("GET")
        .trim()
        .to_ascii_uppercase();
    parsed["responses"]
        .as_array()
        .map(|responses| {
            responses
                .iter()
                .filter_map(|response| {
                    let status = u16::try_from(response["status"].as_u64()?).ok()?;
                    Some(HttpExchange {
                        method: method.clone(),
                        url: url.to_string(),
                        request_body: input["body"].as_str().map(str::to_string),
                        status,
                        response_headers: Vec::new(),
                        response_body: response["body"]
                            .as_str()
                            .filter(|body| !body.trim().is_empty())
                            .map(|body| body.chars().take(8192).collect()),
                        source_tool: "httpflow:race".to_string(),
                        request_header_names: Vec::new(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Tools whose output is agent-authored/echoed content. A flag in
/// their output is not a capture (the agent writing an invented flag
/// into findings.md must not mint its own provenance).
fn tool_output_is_evidence(tool: &str) -> bool {
    !matches!(
        tool,
        "write"
            | "edit"
            | "multiedit"
            | "apply_patch"
            | "todo"
            | "memory"
            | "skill_manage"
            | "investigation"
    )
}

/// Synthetic receipt for script solves: a strict-format flag in
/// recorded tool output auto-creates a *candidate* finding with
/// provenance (tool, call id, output hash). Exchange recording only
/// covered httpflow/raw-http/curl-wget, so python/script solves were
/// unrecorded and finalize-time proof was impossible for exactly the
/// captures that mattered. Candidate only — never confirmed, never
/// platform-accepted; promotion still needs the normal gates.
/// Returns how many candidates were newly created.
fn record_flag_candidates(
    state: &mut EngagementRuntime,
    tool: &str,
    call: &str,
    output: &str,
) -> usize {
    use crate::alphacode_security_core::flag_provenance::{
        contains_decoy_marker, extract_flag_tokens, is_strict_bench_flag,
    };
    if !tool_output_is_evidence(tool) || contains_decoy_marker(output) {
        return 0;
    }
    let mut created = 0;
    for flag in extract_flag_tokens(output) {
        if !is_strict_bench_flag(&flag) {
            continue;
        }
        let already = state.research.findings.iter().any(|finding| {
            finding.notes.iter().any(|note| note.contains(&flag)) || finding.title.contains(&flag)
        });
        if already {
            continue;
        }
        let id = format!(
            "flag-{}",
            &hex::encode(Sha256::digest(flag.as_bytes()))[..12]
        );
        let mut finding = crate::alphacode_security_core::Finding::new(
            id,
            format!("Flag capture candidate {flag}"),
            crate::alphacode_security_core::VulnerabilityClass::Custom("flag_capture".to_string()),
            state.research.objective.clone(),
        );
        finding.stage = crate::alphacode_security_core::finding::FindingStage::Candidate;
        finding
            .stage_history
            .push(crate::alphacode_security_core::finding::StageTransition {
                from: Some(crate::alphacode_security_core::finding::FindingStage::Observation),
                to: crate::alphacode_security_core::finding::FindingStage::Candidate,
                timestamp: chrono::Utc::now().to_rfc3339(),
                reason: "strict-format flag observed in recorded tool output".to_string(),
            });
        finding.tags = vec!["synthetic_receipt".to_string(), "flag_capture".to_string()];
        finding.notes = vec![
            format!("flag: {flag}"),
            format!(
                "provenance: tool={tool} call={call} output_sha256={}",
                hex::encode(Sha256::digest(output.as_bytes()))
            ),
            "candidate only: not platform-accepted; submission verdict must be recorded              before any CONFIRMED claim"
                .to_string(),
        ];
        finding.discovered_by = Some(tool.to_string());
        state.research.add_finding(finding);
        created += 1;
    }
    created
}

/// Public entry for tool dispatch paths that bypass `observe`:
/// record strict-format flags from one tool output as candidate
/// findings. No engagement, no-op (returns 0).
pub fn record_tool_output_flags(session: &str, tool: &str, output: &str) -> Result<usize> {
    if !engagement_exists(session)? {
        return Ok(0);
    }
    update(session, |state| {
        Ok(record_flag_candidates(state, tool, "dispatch", output))
    })
}

/// Audit flags claimed in `text` against everything recorded:
/// exchange bodies/headers plus synthetic-receipt provenance notes
/// (the recorded script-solve captures). Usable at write/claim time,
/// not only finalize.
/// Recorded evidence a claimed flag can be proven against:
/// exchange bodies/headers, proof test exchanges, and synthetic-
/// receipt provenance notes (recorded script-solve captures).
/// Agent-authored finding notes are excluded — they must not mint
/// their own provenance.
fn flag_corpus(state: &EngagementRuntime) -> Vec<&str> {
    let mut corpus: Vec<&str> = state
        .exchanges
        .iter()
        .chain(
            state
                .proofs
                .values()
                .filter_map(|proof| proof.test_exchange.as_ref()),
        )
        .flat_map(|exchange| {
            exchange.response_body.as_deref().into_iter().chain(
                exchange
                    .response_headers
                    .iter()
                    .map(|(_, value)| value.as_str()),
            )
        })
        .collect();
    corpus.extend(
        state
            .research
            .findings
            .iter()
            .filter(|finding| finding.tags.iter().any(|tag| tag == "synthetic_receipt"))
            .flat_map(|finding| finding.notes.iter().map(String::as_str)),
    );
    corpus
}

pub fn audit_flags(
    state: &EngagementRuntime,
    text: &str,
) -> Vec<crate::alphacode_security_core::proof::FlagClaim> {
    crate::alphacode_security_core::proof::audit_flag_claims(text, &flag_corpus(state))
}

/// Goal met *with proof*, computed from recorded state: at least one
/// confirmed/report-stage finding whose proof verifies against the
/// observed exchanges (flag provenance included). Never inferred
/// from report prose, and no longer hardcoded false at the call site.
pub fn goal_met_with_proof(state: &EngagementRuntime) -> bool {
    use crate::alphacode_security_core::finding::FindingStage;
    state.research.findings.iter().any(|finding| {
        matches!(
            finding.stage,
            FindingStage::ConfirmedFinding | FindingStage::Report
        ) && finding.is_reportable(&state.exchanges)
    })
}

pub fn goal_met_with_proof_for_session(session: &str) -> bool {
    with_state_ref(session, goal_met_with_proof)
        .ok()
        .flatten()
        .unwrap_or(false)
}

/// Inject registered session headers into an httpflow-shaped tool
/// input (`headers` object) for names the model did not set, and
/// register their values for redaction. This is the runtime-side
/// half of "model never sees operator values": dispatch calls this
/// after the model produced its input, so operator/custom access
/// headers reach the wire without entering model context or the
/// transcript. Returns how many headers were injected.
pub fn inject_registered_headers(session: &str, input: &mut Value) -> usize {
    if !input.is_object() {
        return 0;
    }
    let Ok(Some(session_headers)) = with_state_ref(session, |state| state.session_headers.clone())
    else {
        return 0;
    };
    let mut injected = 0;
    for headers in session_headers.values() {
        register_header_values(session, headers);
        if !input["headers"].is_object() {
            input["headers"] = json!({});
        }
        if let Some(map) = input["headers"].as_object_mut() {
            for (name, value) in headers {
                let present = map
                    .keys()
                    .any(|existing| existing.eq_ignore_ascii_case(name));
                if !present {
                    map.insert(name.clone(), json!(value));
                    injected += 1;
                }
            }
        }
    }
    injected
}

/// Surface key for probe-loop convergence, when this exchange is a
/// credential-verification submit: a mutating request to a path
/// naming an auth/verification step. Scoped to credential surfaces
/// on purpose — a planned matrix (object ids, race bursts) legitimately
/// repeats a response shape and is bounded by its experiment plan's
/// attempt budget, while a verification submit that keeps returning
/// the same rejection has stopped producing evidence. Query and
/// fragment are dropped so varying parameters cannot mint a fresh
/// surface (and a fresh budget) per attempt.
fn credential_probe_surface(method: &str, url: &str) -> Option<String> {
    if !matches!(
        method.trim().to_ascii_uppercase().as_str(),
        "POST" | "PUT" | "PATCH"
    ) {
        return None;
    }
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?;
    let path = parsed.path().to_ascii_lowercase();
    let credential_step = path.split('/').any(|segment| {
        [
            "otp",
            "mfa",
            "2fa",
            "totp",
            "verify",
            "verification",
            "login",
            "signin",
            "sign-in",
            "auth",
            "token",
            "password",
            "reset",
            "step-up",
            "challenge",
        ]
        .iter()
        .any(|marker| segment.contains(marker))
    });
    credential_step.then(|| {
        format!(
            "{} {}://{}{}",
            method.trim().to_ascii_uppercase(),
            parsed.scheme(),
            host.to_ascii_lowercase(),
            parsed.path()
        )
    })
}

/// Whether an exchange shows a credential wall: the target is
/// asking for a one-time code / second factor the agent may not be
/// able to produce. A wall is a prerequisite statement, not a
/// finding and not a negative.
fn credential_wall_surface(exchange: &HttpExchange) -> Option<String> {
    let body = exchange.response_body.as_deref()?.to_ascii_lowercase();
    let asks_for_code = [
        "otp",
        "one-time code",
        "one time code",
        "verification code",
        "two-factor",
        "two factor",
        "2fa",
        "mfa",
        "authenticator code",
    ]
    .iter()
    .any(|marker| body.contains(marker));
    let is_a_wall = ["required", "enter", "sent", "verify", "pending"]
        .iter()
        .any(|marker| body.contains(marker));
    if !(asks_for_code && is_a_wall) {
        return None;
    }
    let parsed = url::Url::parse(&exchange.url).ok()?;
    Some(format!(
        "{}://{}{}",
        parsed.scheme(),
        parsed.host_str()?.to_ascii_lowercase(),
        parsed.path()
    ))
}

/// Park every lead this converged surface belongs to as Blocked
/// with the exact prerequisite, so the queue stops offering it and
/// the record says what would reopen it. Leads are matched by
/// asset (same origin+path) or by host plus an auth-shaped
/// category. A lead mid-reassessment is parked in the queue map
/// only — its status transition waits for the reassessment, which
/// is the gate that owns it.
fn park_converged_leads(state: &mut EngagementRuntime, surface: &str, attempts: u32) {
    use crate::alphacode_security_core::investigation::InvestigationStatus;
    let Some((_, surface_url)) = surface.split_once(' ') else {
        return;
    };
    let Ok(parsed) = url::Url::parse(surface_url) else {
        return;
    };
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    let reason = format!(
        "probe loop converged on {surface}: {attempts} attempts, the last ones \
         returned no new evidence. Blocked on a credential prerequisite: an \
         operator-supplied fixture that can complete this step (a test account \
         with a deliverable code channel, a TOTP seed fixture, or a second \
         owned account). Reopen when that fixture is in hand or the surface \
         returns a changed response; do not resume submitting codes without one."
    );
    let lead_ids: Vec<String> = state
        .research
        .investigation
        .leads()
        .values()
        .filter(|lead| {
            let asset_host = url::Url::parse(&lead.asset)
                .ok()
                .and_then(|asset| asset.host_str().map(str::to_ascii_lowercase))
                .unwrap_or_else(|| lead.asset.to_ascii_lowercase());
            asset_host == host
                && (lead.asset == surface_url
                    || [
                        "auth",
                        "mfa",
                        "otp",
                        "session",
                        "credential",
                        "login",
                        "verification",
                    ]
                    .iter()
                    .any(|marker| lead.category.to_ascii_lowercase().contains(marker)))
        })
        .map(|lead| lead.id.clone())
        .collect();
    let policy = state.policy.clone().unwrap_or_default();
    for id in lead_ids {
        park_lead(
            state,
            &id,
            &reason,
            "an operator-supplied credential fixture that can complete this step is in hand, or the surface returns a changed response",
        );
        let status = state.research.investigation.leads()[&id].status;
        if matches!(
            status,
            InvestigationStatus::Hypothesized | InvestigationStatus::Investigating
        ) {
            // Best-effort: a pending reassessment refuses the
            // transition, and the parked map still keeps the lead
            // out of the queue until it resolves.
            let _ = state.research.investigation.transition(
                &id,
                InvestigationStatus::Blocked,
                &reason,
                &policy,
            );
        }
    }
}

pub fn observe(
    session: &str,
    call: &str,
    tool: &str,
    input: &Value,
    output: &str,
    failed: bool,
    elapsed_ms: u64,
) -> Result<()> {
    // Audited append-only: observe appends exchanges/synthetic
    // findings and drains via compaction (shape-detectable), and
    // never edits retained evidence or secret-bearing fields in
    // place, so the mirror fold carries over under its shape test.
    update_audited(session, |state| {
        let receipt = state
            .calls
            .get_mut(call)
            .ok_or_else(|| anyhow::anyhow!("missing reserved tool receipt"))?;
        ensure!(
            !receipt.finished && receipt.tool == tool,
            "receipt is already complete or tool mismatches"
        );
        receipt.finished = true;
        receipt.failed = failed;
        receipt.elapsed_ms = elapsed_ms;
        receipt.completed_at = Some(chrono::Utc::now().to_rfc3339());
        receipt.sha256 = Some(hex::encode(Sha256::digest(output.as_bytes())));
        // Script-solve captures enter the ledger here, on every tool
        // path (bash/python included), guarded or not — this is the
        // only recording point all dispatch routes share.
        if !failed {
            record_flag_candidates(state, tool, call, output);
        }
        if state.setup_intents.values().any(|id| id == call) && !failed {
            let captured = HttpExchange::parse_http_transcript(tool, input, output)
                .and_then(|exchange| exchange.response_body)
                .unwrap_or_else(|| output.into());
            let secret_path = hunt_directory(session)?.join("secrets").join(format!(
                "{}.json",
                hex::encode(Sha256::digest(call.as_bytes()))
            ));
            crate::alphacode_security_core::research_session::write_private_atomic(
                &secret_path,
                &serde_json::to_vec(&json!({"call_id":call,"response":captured}))?,
            )?;
        }

        if !failed
            && tool == "httpflow"
            && let Some(exchange) = HttpExchange::parse_http_transcript(tool, input, output)
            && matches!(exchange.status, 521 | 526 | 530)
            && let Ok(url) = url::Url::parse(&exchange.url)
            && let Some(host) = url.host_str()
        {
            if let Some(row) = state
                .dns
                .iter_mut()
                .find(|row| row.host.eq_ignore_ascii_case(host))
            {
                row.edge_status = Some(exchange.status);
            } else {
                state
                    .dns
                    .push(crate::alphacode_security_core::dns_watch::DnsObservation {
                        host: host.into(),
                        cname: None,
                        cname_resolution:
                            crate::alphacode_security_core::dns_watch::Resolution::Failed(
                                "edge error is not DNS evidence".into(),
                            ),
                        edge_status: Some(exchange.status),
                    });
            }
        }
        if !failed && tool == "dnsx" {
            crate::alphacode_security_core::dns_watch::ingest_dnsx(&mut state.dns, output);
            for candidate in crate::alphacode_security_core::dns_watch::candidates(&state.dns) {
                state.coverage.plan_surface(&candidate.host);
                state
                    .research
                    .investigation
                    .discover(&candidate.host, "dnsx");
                if !state.research.investigation.leads().values().any(|lead| {
                    lead.asset == candidate.host && lead.category == "dangling_dns_takeover"
                }) && let Ok(id) = state.research.investigation.propose(
                    &candidate.host,
                    "dangling_dns_takeover",
                    "CNAME destination is NXDOMAIN; provider ownership oracle required",
                ) {
                    state
                        .research
                        .investigation
                        .prioritize(&id, 80, 100, 20, 10)
                        .map_err(anyhow::Error::msg)?;
                }
            }
        }
        if !failed
            && input["url"]
                .as_str()
                .and_then(|url| url::Url::parse(url).ok())
                .is_some_and(|url| url.path().ends_with(".js"))
        {
            let mined = crate::alphacode_security_core::js_mine::mine(output);
            state.bundles.endpoints.extend(mined.endpoints);
            state.bundles.hosts.extend(mined.hosts);
            state.bundles.parameters.extend(mined.parameters);
            state.bundles.feature_flags.extend(mined.feature_flags);
            state
                .bundles
                .state_bearing_verbs
                .extend(mined.state_bearing_verbs);
        }
        // OOB listener state is tool-local; mirror the two facts
        // the reassessment queue needs (a listener exists, a hit
        // landed) into durable state as they are observed.
        if !failed && tool == "oob" {
            match input["action"].as_str() {
                Some("start" | "start_dns") => {
                    state
                        .oob_listener_started_at
                        .get_or_insert_with(|| chrono::Utc::now().to_rfc3339());
                }
                Some("poll") => {
                    if serde_json::from_str::<Value>(output)
                        .ok()
                        .and_then(|value| value["hit_count"].as_u64())
                        .is_some_and(|hits| hits > 0)
                    {
                        state.oob_last_hit_at = Some(chrono::Utc::now().to_rfc3339());
                    }
                }
                _ => {}
            }
        }
        // Scanner/recon output enters the ledger as discovered
        // assets even though its per-request exchanges cannot be
        // reconstructed; the call itself is named unrecorded below.
        if !failed && SCANNER_EVIDENCE_TOOLS.contains(&tool) {
            discover_scanner_assets(state, tool, output);
        }
        if failed {
            state.research.record_tool_failure(
                tool,
                call,
                "tool execution failed; inspect the session transcript",
                chrono::Utc::now(),
            );
            // A failed network call is still network activity the
            // evidence layer cannot record (the request may have
            // reached the target); name it so the gap is visible
            // rather than silent. Experiment subcalls are owned
            // by investigation execute, which records the gap
            // itself when no exchange comes back.
            if !state.in_flight.values().any(|id| id == call)
                && let Some((host, target, reason)) =
                    unrecorded_classification(tool, input, output, true)
            {
                record_unrecorded(state, call, tool, host, target, &reason);
            }
        } else if state.session_guard.is_none() && !state.in_flight.values().any(|id| id == call) {
            // Unguarded path: record exchanges from every HTTP route
            // the hunt uses. Guarded experiments record through their
            // own dispatch/verify flow, unchanged.
            let exchanges = exchanges_from_call(tool, input, output);
            if exchanges.is_empty()
                && let Some((host, target, reason)) =
                    unrecorded_classification(tool, input, output, false)
            {
                // Network activity with no recordable exchange
                // (dynamic bash target, interpreter/scanner,
                // browser eval fetch, unparseable direct-HTTP
                // shape): counted and named in `summary`.
                record_unrecorded(state, call, tool, host, target, &reason);
            }
            for exchange in exchanges {
                // Probe-loop convergence is charged for *every*
                // credential submit, duplicates included: identical
                // exchanges are deduped out of the evidence list
                // below, which is exactly how a submit loop used to
                // stay invisible to every budget — each repeat
                // vanished instead of counting.
                if let Some(surface) = credential_probe_surface(&exchange.method, &exchange.url) {
                    let fingerprint =
                        crate::alphacode_security_core::control_ledger::evidence_fingerprint(
                            exchange.status,
                            exchange.response_body.as_deref(),
                        );
                    if let crate::alphacode_security_core::control_ledger::ProbeConvergence::Converged {
                    attempts,
                    newly_converged: true,
                    ..
                } = state.controls.record_probe_attempt(&surface, &fingerprint)
                {
                    park_converged_leads(state, &surface, attempts);
                }
                }
                let is_new = !state
                    .exchanges
                    .iter()
                    .any(|prior| prior.matches_observed(&exchange));
                if is_new {
                    state
                        .research
                        .investigation
                        .discover(&exchange.url, &exchange.source_tool.clone());
                    state.exchanges.push(exchange);
                }
            }
            compact_exchanges(session, state);
        } else if !state.in_flight.values().any(|id| id == call)
            && !call.contains(":before:")
            && !call.contains(":after:")
        {
            // Guarded hunt, non-experiment call. A human-gated
            // browser navigation/fetch still records its exchange
            // (evidence of the visit, status as observed); other
            // network activity (scanner, browser eval fetch,
            // dynamic bash) is named unrecorded instead of
            // silent. Canary/refresh diagnostics are exempt —
            // recorded as receipts, not experiment evidence.
            let exchanges = if tool == "browser" {
                exchanges_from_call(tool, input, output)
            } else {
                Vec::new()
            };
            if exchanges.is_empty() {
                if let Some((host, target, reason)) =
                    unrecorded_classification(tool, input, output, false)
                {
                    record_unrecorded(state, call, tool, host, target, &reason);
                }
            } else {
                for exchange in exchanges {
                    if !state
                        .exchanges
                        .iter()
                        .any(|prior| prior.matches_observed(&exchange))
                    {
                        state
                            .research
                            .investigation
                            .discover(&exchange.url, &exchange.source_tool.clone());
                        state.exchanges.push(exchange);
                    }
                }
                compact_exchanges(session, state);
            }
        }
        Ok(())
    })
}

/// Discover assets named in scanner/recon output (URLs, and bare
/// hostnames for host-list tools), bounded so a wordlist-sized
/// dump cannot flood the asset map in one call. Returns how many
/// distinct locators were discovered.
fn discover_scanner_assets(state: &mut EngagementRuntime, tool: &str, output: &str) -> usize {
    // 2,000, not 50: a subdomain dump legitimately names thousands of
    // assets in one call, and at 50 the engagement state silently kept
    // ~1% of them. The total asset map stays bounded by the retention
    // drain (`compact_assets`), so this per-call bound only has to stop
    // a single wordlist-sized dump flooding one transaction.
    const MAX_SCANNER_ASSETS_PER_CALL: usize = 2_000;
    let host_list_tool = matches!(tool, "subfinder" | "amass" | "assetfinder" | "dnsx");
    let mut discovered = std::collections::BTreeSet::new();
    for token in output.split(|c: char| {
        c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '[' | ']' | '{' | '}' | ',')
    }) {
        if discovered.len() >= MAX_SCANNER_ASSETS_PER_CALL {
            break;
        }
        let token = token.trim_matches(|c: char| matches!(c, '.' | ')' | '(' | ';' | '|'));
        // naabu/nmap emit bare host:port tokens; record them as
        // locators instead of dropping the port-scan yield.
        let host_port = matches!(tool, "naabu" | "nmap")
            && token.rsplit_once(':').is_some_and(|(host, port)| {
                host.contains('.')
                    && host
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
                    && !port.is_empty()
                    && port.chars().all(|c| c.is_ascii_digit())
            });
        let locator = if host_port
            || token.starts_with("http://")
            || token.starts_with("https://")
            || (host_list_tool
                && token.contains('.')
                && token
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
                && !token.starts_with('-'))
        {
            Some(token.to_string())
        } else {
            None
        };
        if let Some(locator) = locator
            && discovered.insert(locator.clone())
        {
            state.research.investigation.discover(&locator, tool);
        }
    }
    discovered.len()
}

/// Flush the findings ledger for a session at a termination path
/// (run completion, failure, stall-resume handoff). Transactions
/// already flush incrementally; this is the belt-and-braces final
/// write so a hunt that ends between transactions still leaves its
/// ledger current. Best-effort: no engagement, no-op.
pub fn flush_session_state(session: &str) {
    flush_session_state_with_reason(session, None);
}

/// Deadline/heartbeat flush: supervisors that drop a turn on a
/// deadline call this (or `finalize_flush`) so the ledger, cwd
/// mirror, and closing summary on disk are current at the cut, not
/// as of the last completed transaction the agent happened to make.
/// There is no tick hook inside this module — the heartbeat lives in
/// the supervisor — so this is the API it calls.
pub fn heartbeat_flush(session: &str) {
    // Try-lock: a heartbeat that finds a transaction in flight
    // skips its tick; that transaction's own flush is fresher.
    let Ok(_guard) = transaction_lock(session).try_lock() else {
        return;
    };
    // Unchanged tick: state checkpoint and cwd findings.md both
    // carry the stamps the last completed tick saw, so a full
    // read+render+flush+corpus scan would reproduce the same
    // verdict. Two stats instead. Any change — a transaction
    // wrote state, the agent edited findings.md, either file
    // appeared/vanished — moves a stamp and the tick runs in
    // full, preserving the 60s staleness bound for changed files.
    let stamps = heartbeat_stamps(session);
    if heartbeat_unchanged(session, &stamps) {
        return;
    }
    // Baseline = current render: an unchanged ledger is not
    // rewritten every tick, but the mirror still re-sweeps agent
    // prose and repairs a missing/stale runtime section.
    // State here is the cached/disk state unmutated, so the
    // carried fold is valid for it under its shape/secret tests.
    let mut fold = cache_fold_lookup(session);
    match with_state_ref(session, |state| {
        let rendered = state.research.render_findings_ledger();
        flush_findings_ledger_rendered(session, state, &rendered, None, Some(&rendered), &mut fold);
    }) {
        Ok(_) => {}
        Err(_) => return, // Unreadable state: retry next tick, record nothing.
    }
    // Record the pre-flush stamps: if this flush (or a concurrent
    // writer) changed either file, the next tick sees different
    // stamps and runs once more before settling into skips.
    record_heartbeat_stamps(session, stamps);
}

/// Stamps of the two files a heartbeat tick depends on.
#[derive(Clone, PartialEq)]
struct HeartbeatStamps {
    state: Option<CheckpointStamp>,
    findings: Option<FileStamp>,
    /// Fingerprint of the session's registered exact secret values:
    /// registering a secret must force a sweep tick even when no
    /// file changed, or the new value could sit in findings.md
    /// until the next transaction.
    secrets_fingerprint: String,
}

static HEARTBEAT_STAMPS: LazyLock<Mutex<BTreeMap<String, HeartbeatStamps>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

fn heartbeat_stamps(session: &str) -> HeartbeatStamps {
    let registered = REGISTERED_SECRET_VALUES
        .lock()
        .ok()
        .and_then(|registry| registry.get(session).cloned())
        .unwrap_or_default();
    HeartbeatStamps {
        state: path(session).ok().and_then(|path| checkpoint_stamp(&path)),
        findings: working_dir_for(session)
            .map(|dir| dir.join("findings.md"))
            .and_then(|path| file_stamp(&path)),
        secrets_fingerprint: secrets_fingerprint(&registered),
    }
}

fn heartbeat_unchanged(session: &str, stamps: &HeartbeatStamps) -> bool {
    HEARTBEAT_STAMPS
        .lock()
        .ok()
        .and_then(|recorded| recorded.get(session).cloned())
        .is_some_and(|recorded| recorded == *stamps)
}

fn record_heartbeat_stamps(session: &str, stamps: HeartbeatStamps) {
    if let Ok(mut recorded) = HEARTBEAT_STAMPS.lock() {
        // Bounded like the heartbeat registry. Evict a single entry
        // rather than clearing the whole map: a clear forced every
        // live session through a full re-render tick at once, and
        // did so silently. The evicted session simply runs one full
        // tick next period and re-records.
        if recorded.len() >= MAX_HEARTBEAT_SESSIONS
            && !recorded.contains_key(session)
            && let Some(evict) = recorded.keys().next().cloned()
        {
            recorded.remove(&evict);
        }
        recorded.insert(session.to_string(), stamps);
    }
}

/// Findings-mirror heartbeat period. Staleness bound: while the
/// process lives, findings.md is re-swept and refreshed at least
/// this often, so an external deadline kill leaves a file at most
/// ~one period (plus one flush) behind recorded state — not the
/// measured 53/29 minutes, which was "time since the agent last
/// happened to record an update" during a stall loop with no
/// periodic refresh at all (`heartbeat_flush` had no caller).
pub const FINDINGS_HEARTBEAT_SECS: u64 = 60;

/// Cap on concurrent heartbeat threads. One thread per live hunt
/// session is the design; the cap exists so a session-id leak
/// upstream cannot turn into unbounded threads. Hitting it is
/// logged (once, until a slot frees) rather than silent: a session
/// past the cap gets no periodic findings refresh, and that gap
/// must be visible instead of masquerading as 60s freshness.
const MAX_HEARTBEAT_SESSIONS: usize = 256;

/// A heartbeat thread exits when its session has shown no engagement
/// activity for this long. Activity is `ensure_started_in` (per
/// prompt build) and every engagement `update` transaction, so a
/// live hunt — even a stalled one whose turns keep building prompts
/// or recording tool calls — never ages out. Six hours bounds the
/// leak from sessions that end without a termination flush
/// (GUI/server sessions have no finalize call) while staying far
/// past any stall the heartbeat exists to cover; a session that
/// resumes after aging out re-claims a thread on its next
/// `ensure_started_in`.
const HEARTBEAT_STALE_AFTER: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);

#[derive(Clone, Copy)]
struct HeartbeatEntry {
    /// Distinguishes successive threads for the same session id: a
    /// thread whose entry was released and re-claimed (finalize then
    /// resume) must exit instead of double-flushing beside its
    /// replacement.
    generation: u64,
    last_activity: std::time::Instant,
}

static HEARTBEAT_SESSIONS: LazyLock<Mutex<BTreeMap<String, HeartbeatEntry>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));
static HEARTBEAT_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
/// Latch so the cap warning fires once per saturation episode, not
/// once per prompt build of every session past the cap.
static HEARTBEAT_CAP_WARNED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[derive(Debug, PartialEq, Eq)]
enum HeartbeatClaim {
    /// A thread already owns this session; activity was refreshed.
    AlreadyRunning,
    /// The caller must spawn the thread (and roll the claim back if
    /// spawning fails, so the next ensure retries instead of the
    /// session being marked served by a thread that never started).
    Start { generation: u64 },
    /// Registry full; no thread will serve this session.
    AtCap,
}

/// Claim-or-refresh over an explicit registry map, so the lifecycle
/// rules are unit-testable without spawning threads or filling the
/// process-global registry.
fn heartbeat_claim_in(
    sessions: &mut BTreeMap<String, HeartbeatEntry>,
    session: &str,
    now: std::time::Instant,
    cap: usize,
    generation: u64,
) -> HeartbeatClaim {
    if let Some(entry) = sessions.get_mut(session) {
        entry.last_activity = now;
        return HeartbeatClaim::AlreadyRunning;
    }
    if sessions.len() >= cap {
        return HeartbeatClaim::AtCap;
    }
    sessions.insert(
        session.to_string(),
        HeartbeatEntry {
            generation,
            last_activity: now,
        },
    );
    HeartbeatClaim::Start { generation }
}

/// Whether the thread owning `generation` should keep running.
/// Removes the entry and returns `false` when the session went
/// stale; returns `false` without touching the entry when the
/// session was released or re-claimed by a newer thread.
fn heartbeat_continue_in(
    sessions: &mut BTreeMap<String, HeartbeatEntry>,
    session: &str,
    generation: u64,
    now: std::time::Instant,
    stale_after: std::time::Duration,
) -> bool {
    // Copy the entry out first (`HeartbeatEntry` is `Copy`): holding
    // the `get` borrow across the stale-removal arm is a mutable
    // borrow while immutably borrowed (E0502).
    match sessions.get(session).copied() {
        Some(entry) if entry.generation == generation => {
            if now.duration_since(entry.last_activity) > stale_after {
                sessions.remove(session);
                false
            } else {
                true
            }
        }
        _ => false,
    }
}

fn heartbeat_registered(session: &str) -> bool {
    HEARTBEAT_SESSIONS
        .lock()
        .is_ok_and(|sessions| sessions.contains_key(session))
}

/// Refresh a session's heartbeat activity without claiming a thread
/// (engagement transactions are activity; thread ownership stays
/// with `ensure_findings_heartbeat`).
fn heartbeat_touch(session: &str) {
    if let Ok(mut sessions) = HEARTBEAT_SESSIONS.lock()
        && let Some(entry) = sessions.get_mut(session)
    {
        entry.last_activity = std::time::Instant::now();
    }
}

/// Release a session's heartbeat claim: the thread exits on its next
/// tick (within one period) instead of leaking for the life of the
/// process. Called from the termination flush; a resumed session
/// re-claims via `ensure_started_in`.
fn heartbeat_release(session: &str) {
    if let Ok(mut sessions) = HEARTBEAT_SESSIONS.lock() {
        sessions.remove(session);
        if sessions.len() < MAX_HEARTBEAT_SESSIONS {
            HEARTBEAT_CAP_WARNED.store(false, std::sync::atomic::Ordering::Relaxed);
        }
    }
    if let Ok(mut recorded) = HEARTBEAT_STAMPS.lock() {
        recorded.remove(session);
    }
}

/// Whether this session is in an engagement/hunt context, whether or
/// not an operator scope grant was installed for it. This is the
/// arming signal for hunt-mode hardening: a no-grant hunt reads the
/// same attacker-controlled target content as a scoped one, so
/// hardening that only arms on a grant leaves exactly those hunts
/// unprotected. Ledger-only (CTF) sessions are excluded — they run
/// the ledger without the hunt scaffold, and their workflows
/// legitimately download and run challenge artifacts. The hunt
/// scaffold itself is only ever seeded inside an ensured engagement,
/// so engagement presence covers it.
pub fn engagement_active(session: &str) -> bool {
    if is_ledger_only(session) {
        return false;
    }
    heartbeat_registered(session) || engagement_exists(session).unwrap_or(false)
}

/// Start the per-session heartbeat once. The thread only ever
/// calls the best-effort `heartbeat_flush`; with no engagement or
/// no bound working directory that is a no-op. The thread exits
/// when the session is released (termination flush) or goes stale
/// (see [`HEARTBEAT_STALE_AFTER`]).
fn ensure_findings_heartbeat(session: &str) {
    let generation = HEARTBEAT_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let claim = {
        let Ok(mut sessions) = HEARTBEAT_SESSIONS.lock() else {
            return;
        };
        heartbeat_claim_in(
            &mut sessions,
            session,
            std::time::Instant::now(),
            MAX_HEARTBEAT_SESSIONS,
            generation,
        )
    };
    let generation = match claim {
        HeartbeatClaim::AlreadyRunning => return,
        HeartbeatClaim::AtCap => {
            if !HEARTBEAT_CAP_WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                crate::logging::warn(&format!(
                    "findings heartbeat cap reached ({MAX_HEARTBEAT_SESSIONS} sessions); \
                     session {session} and any further sessions get no periodic \
                     findings refresh until a heartbeat slot frees"
                ));
            }
            return;
        }
        HeartbeatClaim::Start { generation } => generation,
    };
    let thread_session = session.to_string();
    let spawned = std::thread::Builder::new()
        .name("findings-heartbeat".to_string())
        .spawn(move || {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(FINDINGS_HEARTBEAT_SECS));
                let keep_running = HEARTBEAT_SESSIONS.lock().is_ok_and(|mut sessions| {
                    heartbeat_continue_in(
                        &mut sessions,
                        &thread_session,
                        generation,
                        std::time::Instant::now(),
                        HEARTBEAT_STALE_AFTER,
                    )
                });
                if !keep_running {
                    break;
                }
                heartbeat_flush(&thread_session);
            }
        });
    if let Err(error) = spawned {
        // Roll the claim back: leaving the session registered would
        // mark it served forever by a thread that never started, and
        // every later ensure would no-op. Removing it makes the next
        // `ensure_started_in` retry the spawn.
        if let Ok(mut sessions) = HEARTBEAT_SESSIONS.lock()
            && sessions
                .get(session)
                .is_some_and(|entry| entry.generation == generation)
        {
            sessions.remove(session);
        }
        crate::logging::warn(&format!(
            "findings heartbeat spawn failed for session {session}: {error}; \
             will retry on next engagement contact"
        ));
    }
}

/// Termination flush with the reason recorded in the closing
/// summary (deadline, operator stop, completion, failure).
pub fn finalize_flush(session: &str, reason: &str) {
    flush_session_state_with_reason(session, Some(reason));
}

fn flush_session_state_with_reason(session: &str, reason: Option<&str>) {
    // Termination path: release the heartbeat claim so its thread
    // exits within one period instead of leaking per session. A
    // resumed session re-claims on its next `ensure_started_in`.
    heartbeat_release(session);
    match with_state_ref(session, |state| {
        flush_findings_ledger(session, state, "", reason)
    }) {
        Ok(_) => {}
        Err(error) => {
            crate::logging::warn(&format!("findings ledger flush skipped: {error}"));
        }
    }
    // Re-derivable caches go with the termination flush; the
    // registries (working dir, ledger-only, retained secrets)
    // stay, because this path is resume-able and only the true
    // session-close path may clear those — see
    // `clear_session_registries`.
    clear_session_caches(session);
}

impl EngagementRuntime {
    pub fn summary(&self) -> Value {
        // One ranked gap pass and one confirmed-findings
        // verification for every consumer below (posture, markdown,
        // strategy, submission decision): each used to recompute
        // the full matrix / proof check independently.
        let crate::alphacode_security_core::gap_audit::GapViews {
            total: gap_total,
            setup_count: gap_setup_count,
            quick_wins: gap_quick_wins,
            markdown: coverage_gaps_markdown,
        } = self.coverage.gap_views(8);
        let confirmed = crate::operator_handoff::confirmed_findings(self);
        let investigation = &self.research.investigation;
        let mut lead_states = std::collections::BTreeMap::new();
        for lead in investigation.leads().values() {
            *lead_states
                .entry(format!("{:?}", lead.status).to_lowercase())
                .or_insert(0usize) += 1;
        }
        let all_gaps = investigation.coverage_gaps();
        let coverage_gaps_total = all_gaps.len();
        let gap_samples: Vec<_> = all_gaps
            .into_iter()
            .take(5)
            .map(|a| a.locator.clone())
            .collect();
        // Blocked leads with their blocker text: the provisioning
        // queue. Each names endpoint, blocker, and reopen path so a
        // resumed hunt re-provisions instead of rediscovering.
        let blocked_leads: Vec<Value> = investigation
            .leads()
            .values()
            .filter(|lead| {
                matches!(
                    lead.status,
                    crate::alphacode_security_core::investigation::InvestigationStatus::Blocked
                )
            })
            .map(|lead| {
                json!({
                    "lead_id": lead.id,
                    "asset": lead.asset,
                    "category": lead.category,
                    "blocker": lead.blocker,
                    "reopen_condition": reopen_condition_for(
                        lead.blocker.as_deref().unwrap_or(""),
                        &lead.category,
                    ),
                    "reopen": "investigation action=reopen with a reason once the prerequisite is in hand (no new proof required for blocked leads)",
                })
            })
            .collect();
        // Automatic reassessment surfacing: research-pending
        // leads plus blocked/parked leads whose blocker may have
        // changed (scope installed, fixture in hand, OOB listener
        // started, new evidence on the host). The count is the
        // queue length — it used to count only research-pending
        // leads, so blocked hypotheses never resurfaced.
        let reassessment_queue = reassessment_queue(self);
        let pending_reassessments = reassessment_queue.len();
        // Blind classes cannot be confirmed from the target's own reply: an
        // SSRF fetch, an XXE entity, or a command-injection execution either
        // reaches a listener the engagement controls or it is unobservable.
        // The `oob` tool is that listener, bounded by target-to-operator
        // routability — say both halves here instead of letting the model
        // record absence as a negative or assume a loopback listener is
        // reachable from a remote target.
        let out_of_band_blind_classes = json!({
            "available": true,
            "tool": "oob",
            "classes": ["ssrf", "xxe", "command_injection"],
            "effect": "Confirm blind classes with the oob listener: action=start, embed callback_url + probe label in the probe, action=poll for the hit (token + label + peer IP). Bound: the target must route back to this host (lab/LAN, forwarded port, or operator tunnel via public_base_url); a loopback listener proves nothing against a remote target. No hit is inconclusive with cause `control_not_reached`, never `contradicts`."
        });
        // Credential walls seen in recent exchanges: a wall plus
        // no fixture in hand is a blocked lead with an exact
        // prerequisite, not a reason to keep submitting.
        let mut credential_walls: Vec<Value> = Vec::new();
        for exchange in self.exchanges.iter().rev().take(200) {
            if let Some(surface) = credential_wall_surface(exchange)
                && !credential_walls
                    .iter()
                    .any(|wall| wall["surface"] == surface)
            {
                credential_walls.push(json!({
                    "surface": surface,
                    "prerequisite": "a self-provisioned fixture that can complete this step (own test account with a deliverable code channel, TOTP seed, or second owned account); operator-only only for KYC/paid/invite/admin gates",
                    "self_provisionable": true,
                    "action": "provision the fixture yourself; if it cannot be provisioned, park only this lead with its reopen condition and move to independent work — never ask the operator for accounts",
                }));
            }
        }
        json!({
            "session_id": self.research.session_id,
            "objective": redact_for_export(self, &self.research.objective),
            "out_of_band_blind_classes": out_of_band_blind_classes,
            "assets": investigation.assets().len(),
            "leads": investigation.leads().len(),
            "lead_states": lead_states,
            "coverage_gaps": coverage_gaps_total,
            "coverage_gaps_total": coverage_gaps_total,
            "coverage_gap_samples": gap_samples,
            "pending_reassessments": pending_reassessments,
            "pending_reassessment_leads": reassessment_queue,
            "chains": investigation.chain_transitions().len(),
            "tool_calls": self.ledger.tool_calls,
            "tool_call_budget": self.ledger.tool_call_budget,
            "indeterminate_calls": self
                .calls
                .iter()
                .filter(|(_, r)| !r.finished)
                .map(|(id, _)| id)
                .collect::<Vec<_>>(),
            "observed_exchanges": self.exchanges.len(),
            "archived_exchanges": self.archived_exchanges,
            "archived_receipts": self.archived_receipts,
            // Retention-bound drains (proofs/controls/bundles/dns)
            // are archived to hunt/*-archive.jsonl, never dropped;
            // these counts are the visible marker that state is a
            // retained window, not the whole record.
            "archived_collections": archive_counts(&self.research.session_id),
            "retained_collections": {
                "proofs": self.proofs.len(),
                "control_records": self.controls.len(),
                "dns_observations": self.dns.len(),
                "bundle_endpoints": self.bundles.endpoints.len(),
                "bundle_hosts": self.bundles.hosts.len(),
            },
            // Evidence the layer could not record (dynamic-target
            // or interpreter/scanner bash, browser eval fetch,
            // scanner binaries, failed direct-HTTP calls). Non-zero
            // means gates keyed on exchanges are seeing only part
            // of the hunt; the named list says exactly which calls
            // (tool/host/time/reason, most recent window) instead
            // of a bare count.
            "evidence_unrecorded_network_calls": self.unrecorded_network_calls,
            "evidence_unrecorded_network": self.unrecorded_network,
            "evidence_unrecorded_note": if self.unrecorded_network_calls as usize > self.unrecorded_network.len() {
                "list is the most recent window; the count is the engagement total"
            } else {
                "every unrecorded network call is listed"
            },
            "scope": {
                "policy_installed": self.policy.is_some(),
                "grant": self.scope_grant,
                "posture": if self.policy.is_some() {
                    "findings are verified against the installed operator policy; out-of-scope endpoints are refused"
                } else {
                    "no scope policy installed; findings are recorded scope-unverified, never scope-approved. Scope installs from the operator instruction/program policy — fetch the policy yourself; never ask the operator for commands or tokens."
                },
                "operator_request": if self.policy.is_some() {
                    Value::Null
                } else {
                    crate::operator_handoff::scope_request(self, &[], &[], None, None)
                },
            },
            // The submission decision gate: never null. Pending until
            // the operator records approved/rejected out of band; the
            // next-step guidance that used to occupy this key is
            // operator_next_step below.
            "operator_decision": crate::operator_handoff::submission_decision_with_confirmed(self, &confirmed),
            "operator_next_step": self.last_operator_decision,
            "coverage": crate::operator_handoff::coverage_posture_with_gap_count(self, gap_total),
            "submission": {
                "confirmed_findings": confirmed.len(),
                "report_artifact": "hunt/submission-report.md",
                "decision_request_artifact": "hunt/operator-decision-request.json",
                "scope_request_artifact": "hunt/operator-scope-request.json",
            },
            "proof_checked_experiments": self.proofs.keys().collect::<Vec<_>>(),
            "root_cause_groups": self.dedup.groups(),
            "retests": self.retests,
            "coverage_gaps_markdown": coverage_gaps_markdown,
            "invalid_measurements": self.invalid_measurements,
            "parked_hypotheses": parked_hypotheses_view(self),
            "oob": {
                "listener_started_at": self.oob_listener_started_at,
                "last_hit_at": self.oob_last_hit_at,
            },
            // Duplicate side-effect guard state: distinct mutating
            // fingerprints fired, and how many were repeats. The
            // guard warns at dispatch with the prior receipt; it
            // never blocks (races/retests/differentials are
            // legitimate identical mutations).
            "mutating_requests": {
                "distinct_fingerprints": self.mutating_requests.len(),
                "duplicate_firings": self.mutating_requests.values().map(|r| r.count.saturating_sub(1)).sum::<u64>(),
            },
            // Credential surfaces whose probe loop converged: further
            // submits are refused at dispatch until a blocked lead
            // for the host is reopened on fresh evidence. Named here
            // so the stop reaches the model as state, not folklore.
            "probe_convergence": self.controls.converged_surfaces().iter().map(|streak| json!({
                "surface": streak.surface,
                "attempts": streak.attempts,
                "no_new_evidence_streak": streak.no_new_evidence_streak,
                "reopen_condition": streak.reopen_condition,
                "action": "stop submitting to this surface; park the lead with its credential prerequisite, provision the fixture yourself, and work independent surface instead of looping",
            })).collect::<Vec<_>>(),
            "credential_walls": credential_walls,
            "blocked_leads": blocked_leads,
            "provisioning_queue": "blocked_leads + credential_walls are the self-provisioning queue: each names the surface and prerequisite with self_provisionable where applicable; provision it yourself, then reopen the lead with a reason. Only KYC/paid/invite/admin or deliverable-channel fixtures are operator asks. A hunt is not complete while actionable coverage remains.",
            "bundle_inventory": self.bundles,
            "takeover_candidates": crate::alphacode_security_core::dns_watch::candidates(&self.dns),
            "research_summary": investigation.research_summary(),
            "strategy": crate::hunt_strategy::strategy_with_views(self, confirmed.len(), &gap_quick_wins, gap_setup_count),
            "interpretation": "Proof checks record controlled differentials, not confirmed impact or complete coverage. Use gaps, blocked reasons, and reassessments to adapt next steps. Follow strategy.mode/directive: it is computed from recorded yield, coverage and context, not a suggestion to re-derive."
        })
    }

    pub fn record_root(&mut self, candidate: DedupCandidate) -> Result<()> {
        ensure!(
            self.proofs.contains_key(&candidate.finding_id),
            "root grouping requires a proof-checked investigation ID"
        );
        ensure!(
            self.dedup.disposition_of(&candidate.finding_id).is_none(),
            "root grouping already recorded for this finding"
        );
        self.root_candidates.push(candidate.clone());
        self.dedup.submit(candidate);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exchange(url: &str, status: u16) -> HttpExchange {
        HttpExchange {
            method: "GET".to_string(),
            url: url.to_string(),
            request_body: None,
            status,
            response_headers: Vec::new(),
            response_body: None,
            source_tool: "httpflow".to_string(),
            request_header_names: Vec::new(),
        }
    }

    fn runtime_with_exchanges(exchanges: Vec<HttpExchange>) -> EngagementRuntime {
        EngagementRuntime {
            version: 1,
            policy: None,
            research: ResearchSession::new("test-session", "test objective"),
            ledger: ResourceLedger::default(),
            calls: BTreeMap::new(),
            exchanges,
            plans: BTreeMap::new(),
            in_flight: BTreeMap::new(),
            proofs: BTreeMap::new(),
            dedup: Deduplicator::new(),
            root_candidates: Vec::new(),
            adjudications: BTreeMap::new(),
            retests: BTreeMap::new(),
            session_guard: None,
            controls: Default::default(),
            coverage: Default::default(),
            invalid_measurements: Default::default(),
            phase_started_at: None,
            dispatch_attempts: Default::default(),
            bundles: Default::default(),
            dns: Default::default(),
            active_queue: Default::default(),
            setup_intents: Default::default(),
            parked: Default::default(),
            session_headers: Default::default(),
            scope_grant: None,
            archived_exchanges: 0,
            archived_receipts: 0,
            archived_call_id_hashes: Default::default(),
            unrecorded_network_calls: 0,
            unrecorded_network: Vec::new(),
            parked_details: BTreeMap::new(),
            mutating_requests: BTreeMap::new(),
            oob_listener_started_at: None,
            oob_last_hit_at: None,
            last_operator_decision: None,
        }
    }

    /// A proof-checked IDOR finding against example.com, with the
    /// baseline/treatment pair recorded as observed exchanges.
    fn proof_checked_finding(
        tags: Vec<String>,
    ) -> (EngagementRuntime, crate::alphacode_security_core::Finding) {
        use crate::alphacode_security_core::proof::{BaselineComparison, ProofEffect, ProofStep};
        let url = "https://example.com/api/users/2";
        let mut baseline = exchange(url, 403);
        baseline.response_body = Some("forbidden".to_string());
        let mut treatment = exchange(url, 200);
        treatment.response_body = Some(format!(
            "{{\"email\":\"owner@example.com\"}} {}",
            "x".repeat(200)
        ));
        let proof = ProofObject {
            finding_id: "lead-1".to_string(),
            test_exchange: Some(treatment.clone()),
            reproduction: vec![ProofStep {
                action: format!("GET {url} as the non-owner actor"),
                expected_observation: "403 for another actor's object".to_string(),
                tool: Some("httpflow".to_string()),
            }],
            expected_behavior: "non-owner receives 403".to_string(),
            observed_behavior: "non-owner received the owner's record".to_string(),
            baseline: Some(BaselineComparison::new(
                "owner control",
                baseline.clone(),
                treatment.clone(),
            )),
            effect: Some(ProofEffect::BodyMarker {
                marker: "owner@example.com".to_string(),
            }),
        };
        let mut state = runtime_with_exchanges(vec![baseline, treatment]);
        state.proofs.insert("lead-1".to_string(), proof.clone());
        let mut finding = crate::alphacode_security_core::Finding::new(
            "lead-1".to_string(),
            "IDOR on user record".to_string(),
            crate::alphacode_security_core::VulnerabilityClass::IdorBola,
            "https://example.com".to_string(),
        );
        finding.endpoint = Some(url.to_string());
        finding.tags = tags;
        finding.proof = Some(proof);
        (state, finding)
    }

    /// P3: no policy installed records scope-unverified; a policy
    /// installed with the endpoint outside refuses; inside verifies
    /// and names the grant.
    #[test]
    fn finalize_distinguishes_no_policy_from_outside_policy() {
        let (mut state, finding) =
            proof_checked_finding(vec!["proof_artifact:cross_actor_object".to_string()]);

        let (_, scope) =
            validate_hunt_finding(&state, &finding, None).expect("no policy records, not refuses");
        assert_eq!(scope, ScopeVerification::UnverifiedNoPolicy);

        let outside = crate::alphacode_security_core::ScopePolicy::from_lists(
            &["other.test".to_string()],
            &[],
            true,
            &[],
            0,
            0,
        );
        let err = validate_hunt_finding(&state, &finding, Some(&outside))
            .expect_err("installed policy, endpoint outside: refuse");
        assert!(err.to_string().contains("outside installed scope"), "{err}");

        let inside = crate::alphacode_security_core::ScopePolicy::from_lists(
            &["example.com".to_string()],
            &[],
            true,
            &[],
            0,
            0,
        );
        state.scope_grant = Some(crate::tool::scope::ScopeGrant::new(
            "operator_env:ALPHACODE_RUN_SCOPE",
            &inside,
        ));
        let (_, scope) =
            validate_hunt_finding(&state, &finding, Some(&inside)).expect("inside policy verifies");
        match scope {
            ScopeVerification::Verified { grant_source, .. } => {
                assert_eq!(
                    grant_source.as_deref(),
                    Some("operator_env:ALPHACODE_RUN_SCOPE")
                );
            }
            other => panic!("expected verified, got {other:?}"),
        }
    }

    /// P6: an IDOR finding whose proof presents no cross-actor
    /// object artifact downgrades to an observation, naming the
    /// missing artifact; declaring it passes the gate.
    #[test]
    fn class_proof_gate_downgrades_missing_artifact() {
        // The recorded 403-control / 200-treatment pair derives the
        // cross-actor artifact with no tag declared.
        let (state, finding) = proof_checked_finding(Vec::new());
        assert!(validate_hunt_finding(&state, &finding, None).is_ok());

        // Tag-only: strip the pair/effect from the finding's proof
        // and declare the kind — claimed-without-proof downgrades.
        let (state, mut finding) =
            proof_checked_finding(vec!["proof_artifact:cross_actor_object".to_string()]);
        if let Some(proof) = &mut finding.proof {
            proof.baseline = None;
            proof.effect = None;
        }
        let err = validate_hunt_finding(&state, &finding, None)
            .expect_err("tag-declared artifact without derived evidence downgrades");
        let message = err.to_string();
        assert!(
            message.contains("downgraded to observation")
                || message.contains("needs independently recorded proof"),
            "{message}"
        );
    }

    /// P4: bash curl/wget become provenance-marked exchanges; a
    /// status is recorded only when the output carries one.
    #[test]
    fn bash_curl_records_lower_fidelity_exchange() {
        let exchanges = exchanges_from_call(
            "bash",
            &json!({"command": "curl -s -H 'Authorization: Bearer x' https://example.com/api/users/2"}),
            "{\"id\":2}",
        );
        assert_eq!(exchanges.len(), 1);
        assert_eq!(exchanges[0].source_tool, "bash:curl");
        assert_eq!(exchanges[0].status, 0, "no status line, no invented 200");
        assert_eq!(exchanges[0].request_header_names, vec!["authorization"]);

        let exchanges = exchanges_from_call(
            "bash",
            &json!({"command": "curl -i https://example.com/admin"}),
            "HTTP/1.1 403 Forbidden\ncontent-type: text/html\n\nno",
        );
        assert_eq!(exchanges[0].status, 403);

        // Dynamic target: nothing honest to record.
        assert!(
            exchanges_from_call("bash", &json!({"command": "curl \"$TARGET\""}), "x").is_empty()
        );
    }

    /// webfetch and browser session fetch/navigation record
    /// exchanges like httpflow does; a webfetch run-cache answer
    /// sent no request and records nothing.
    #[test]
    fn webfetch_and_browser_record_exchanges() {
        let exchanges = exchanges_from_call(
            "webfetch",
            &json!({"url": "https://example.com/api", "method": "POST", "body": "{}", "headers": {"authorization": "Bearer x"}}),
            "Fetched https://example.com/api (0.1KB, 1 lines)\n\n{\"ok\":true}",
        );
        assert_eq!(exchanges.len(), 1);
        assert_eq!(exchanges[0].source_tool, "webfetch");
        assert_eq!(exchanges[0].method, "POST");
        assert_eq!(
            exchanges[0].status, 0,
            "unstated status is unknown, not 200"
        );
        assert_eq!(exchanges[0].request_header_names, vec!["authorization"]);

        let exchanges = exchanges_from_call(
            "webfetch",
            &json!({"url": "https://example.com/gone"}),
            "Fetched https://example.com/gone (0.0KB, 1 lines)\nHTTP 404 Not Found\n\nnope",
        );
        assert_eq!(exchanges[0].status, 404);

        let cached = "https://example.com/gone already returned HTTP 404 earlier in this \
                      session; answered from the run cache instead of re-fetching.";
        assert!(
            exchanges_from_call(
                "webfetch",
                &json!({"url": "https://example.com/gone"}),
                cached
            )
            .is_empty()
        );
        assert!(
            unrecorded_classification(
                "webfetch",
                &json!({"url": "https://example.com/gone"}),
                cached,
                false
            )
            .is_none(),
            "a cache answer sent no request; nothing is unrecorded"
        );

        let exchanges = exchanges_from_call(
            "browser",
            &json!({"action": "fetch", "url": "https://example.com/graphql", "method": "POST", "body": "{}"}),
            "{\"status\":200,\"url\":\"https://example.com/graphql\",\"headers\":{\"content-type\":\"application/json\"},\"body\":\"{\\\"data\\\":{}}\",\"truncated\":false}\n\n(type: object)",
        );
        assert_eq!(exchanges.len(), 1);
        assert_eq!(exchanges[0].source_tool, "browser:fetch");
        assert_eq!(exchanges[0].status, 200);
        assert_eq!(exchanges[0].response_headers.len(), 1);

        let exchanges = exchanges_from_call(
            "browser",
            &json!({"action": "open", "url": "https://example.com/login"}),
            "tab_id: 3\nurl: https://example.com/login\ntitle: Login\nstatus: complete",
        );
        assert_eq!(exchanges.len(), 1);
        assert_eq!(exchanges[0].source_tool, "browser:open");
        assert_eq!(exchanges[0].status, 0);
    }

    /// Typed probes record one exchange per request, provenance
    /// `probe:<action>`, headers transcribed (Set-Cookie redacted by
    /// the tool), transport failure kept at status 0.
    #[test]
    fn probe_records_typed_exchanges() {
        let output = json!({
            "probe": "probe",
            "action": "cors_check",
            "url": "https://example.com/api",
            "class_slug": "cors",
            "verdict": "candidate",
            "signals": [],
            "exchanges": [
                {
                    "method": "GET",
                    "url": "https://example.com/api",
                    "status": 200,
                    "response_headers": [
                        ["access-control-allow-origin", "https://probe.invalid"],
                        ["set-cookie", "session=<redacted>; HttpOnly"]
                    ],
                    "body_preview": "{}",
                    "request_header_names": ["origin"]
                },
                {
                    "method": "GET",
                    "url": "https://example.com/api",
                    "status": 0,
                    "response_headers": [],
                    "body_preview": "",
                    "request_header_names": ["origin"],
                    "error": "timed out"
                }
            ],
            "interpretation": "x",
            "next_step": "y"
        })
        .to_string();
        let exchanges = exchanges_from_call(
            "probe",
            &json!({"action": "cors_check", "url": "https://example.com/api"}),
            &output,
        );
        assert_eq!(exchanges.len(), 2);
        assert_eq!(exchanges[0].source_tool, "probe:cors_check");
        assert_eq!(exchanges[0].status, 200);
        assert_eq!(exchanges[0].request_header_names, vec!["origin"]);
        assert_eq!(
            exchanges[0].response_headers[1],
            (
                "set-cookie".to_string(),
                "session=<redacted>; HttpOnly".to_string()
            )
        );
        assert_eq!(
            exchanges[1].status, 0,
            "transport failure invents no status"
        );
        assert!(exchanges[1].response_body.is_none());

        // Unparseable probe output records nothing and is named.
        assert!(
            exchanges_from_call("probe", &json!({"url": "https://example.com"}), "boom").is_empty()
        );
        assert!(
            unrecorded_classification(
                "probe",
                &json!({"action": "cors_check", "url": "https://example.com/api"}),
                "boom",
                false
            )
            .is_some()
        );
    }

    /// Hunt-network tools journal like every other direct path:
    /// graphql and har replay transcribe exchanges from their
    /// structured output, ws is named unrecorded, and local har
    /// actions are neither.
    #[test]
    fn hunt_net_tools_record_or_name_their_traffic() {
        let exchanges = exchanges_from_call(
            "graphql",
            &json!({"action": "introspect", "url": "https://example.com/graphql", "headers": {"authorization": "Bearer x"}}),
            &json!({"action": "introspect", "method": "POST", "url": "https://example.com/graphql", "status": 200, "signals": ["introspection_enabled"], "body_preview": "{\"data\":{}}"}).to_string(),
        );
        assert_eq!(exchanges.len(), 1);
        assert_eq!(exchanges[0].source_tool, "graphql:introspect");
        assert_eq!(exchanges[0].method, "POST");
        assert_eq!(exchanges[0].status, 200);
        assert_eq!(exchanges[0].request_header_names, vec!["authorization"]);
        assert!(
            !exchanges[0]
                .request_body
                .as_deref()
                .unwrap_or_default()
                .contains("Bearer"),
            "credential values never enter the journal"
        );

        let exchanges = exchanges_from_call(
            "har",
            &json!({"action": "replay", "index": 3, "url": "https://example.com/api/users/2"}),
            &json!({"replayed_index": 3, "method": "DELETE", "url": "https://example.com/api/users/2", "status": 403, "body_preview": "denied"}).to_string(),
        );
        assert_eq!(exchanges.len(), 1);
        assert_eq!(exchanges[0].source_tool, "har:replay");
        assert_eq!(exchanges[0].method, "DELETE");
        assert!(exchanges[0].request_body.is_none());

        // Local har actions record nothing and name nothing.
        for action in ["list", "search", "record"] {
            let input = json!({"action": action, "url": "https://example.com/"});
            assert!(
                exchanges_from_call("har", &input, "{}").is_empty(),
                "{action}"
            );
            assert!(
                unrecorded_classification("har", &input, "{}", false).is_none(),
                "{action}"
            );
        }
        // ws frames and unparseable/failed hunt-net calls are named.
        for (tool, input, failed) in [
            ("ws", json!({"url": "wss://example.com/socket"}), false),
            (
                "graphql",
                json!({"action": "query", "url": "https://example.com/graphql", "query": "{ me { id } }"}),
                true,
            ),
            (
                "har",
                json!({"action": "replay", "index": 0, "url": "https://example.com/"}),
                false,
            ),
        ] {
            assert!(
                unrecorded_classification(tool, &input, "boom", failed).is_some(),
                "{tool} must be named, not silent"
            );
        }
        // GraphQL mutations fingerprint for the duplicate guard.
        let requests = mutating_requests_from_call(
            "graphql",
            &json!({"action": "query", "url": "https://example.com/graphql", "query": "mutation { pay }"}),
        );
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "POST");
    }

    /// Every network path that cannot record an exchange is
    /// named by the classification; local/offline calls are not.
    #[test]
    fn unrecorded_classification_names_every_gap() {
        let cases: Vec<(&str, Value, &str, bool, Option<&str>)> = vec![
            (
                "browser",
                json!({"action": "eval", "script": "return await (await fetch('https://example.com/api/me')).text()"}),
                "{}",
                false,
                Some("example.com"),
            ),
            (
                "nuclei",
                json!({"target": "https://example.com"}),
                "[]",
                false,
                Some("example.com"),
            ),
            (
                "bash",
                json!({"command": "curl \"$TARGET\""}),
                "x",
                false,
                None,
            ),
            (
                "bash",
                json!({"command": "python3 exploit.py https://example.com/login"}),
                "done",
                false,
                Some("example.com"),
            ),
            (
                "webfetch",
                json!({"url": "https://example.com/api?token=secret"}),
                "",
                true,
                Some("example.com"),
            ),
            (
                "httpflow",
                json!({"action": "compare_actors", "url": "https://example.com/api/users/2"}),
                "{}",
                false,
                Some("example.com"),
            ),
        ];
        for (tool, input, output, failed, host) in cases {
            let (got_host, target, reason) =
                unrecorded_classification(tool, &input, output, failed)
                    .unwrap_or_else(|| panic!("{tool} must be classified unrecorded"));
            assert_eq!(got_host.as_deref(), host, "{tool}");
            assert!(!reason.is_empty(), "{tool}");
            if let Some(target) = target {
                assert!(!target.contains("secret"), "query never stored: {target}");
                assert!(!target.contains('?'), "{target}");
            }
        }
        // Local/offline shapes are not network gaps.
        assert!(
            unrecorded_classification(
                "bash",
                &json!({"command": "python3 solve.py"}),
                "flag",
                false
            )
            .is_none()
        );
        assert!(
            unrecorded_classification(
                "httpflow",
                &json!({"action": "compare_preview"}),
                "{}",
                false
            )
            .is_none()
        );
        assert!(
            unrecorded_classification(
                "browser",
                &json!({"action": "eval", "script": "return document.title"}),
                "Login",
                false
            )
            .is_none()
        );
        assert!(unrecorded_classification("read", &json!({}), "x", false).is_none());
    }

    /// The unrecorded list is bounded, counted in total, and
    /// surfaced by name in summary + closing summary.
    #[test]
    fn unrecorded_list_is_bounded_and_surfaced() {
        let mut state = runtime_with_exchanges(Vec::new());
        for i in 0..(MAX_UNRECORDED_NETWORK_DETAIL + 5) {
            record_unrecorded(
                &mut state,
                &format!("call-{i}"),
                "nuclei",
                Some("example.com".into()),
                Some("https://example.com/".into()),
                "scanner output held as call receipt only",
            );
        }
        assert_eq!(
            state.unrecorded_network_calls as usize,
            MAX_UNRECORDED_NETWORK_DETAIL + 5
        );
        assert_eq!(
            state.unrecorded_network.len(),
            MAX_UNRECORDED_NETWORK_DETAIL
        );
        assert_eq!(
            state.unrecorded_network[0].call_id, "call-5",
            "oldest detail rows drain first"
        );
        let summary = state.summary();
        assert_eq!(
            summary["evidence_unrecorded_network"]
                .as_array()
                .map(Vec::len),
            Some(MAX_UNRECORDED_NETWORK_DETAIL)
        );
        assert!(
            summary["evidence_unrecorded_note"]
                .as_str()
                .is_some_and(|note| note.contains("recent window"))
        );
        let closing = closing_summary(&state, None);
        assert!(
            closing.contains("Evidence unrecorded: nuclei https://example.com/"),
            "{closing}"
        );
    }

    fn blocked_lead(
        state: &mut EngagementRuntime,
        asset: &str,
        category: &str,
        blocker: &str,
    ) -> String {
        state.research.investigation.discover(asset, "test");
        let id = state
            .research
            .investigation
            .propose(asset, category, "test claim")
            .unwrap();
        state
            .research
            .investigation
            .transition(
                &id,
                crate::alphacode_security_core::investigation::InvestigationStatus::Blocked,
                blocker,
                &Default::default(),
            )
            .unwrap();
        id
    }

    /// Blocked leads resurface when their blocker may have
    /// changed: fixture in hand, scope installed, OOB listener
    /// started, new evidence on the host. Parked leads carry
    /// reason + reopen trigger; unparking clears both maps.
    #[test]
    fn blocked_leads_resurface_when_blocker_changes() {
        let mut state = runtime_with_exchanges(Vec::new());
        let credential = blocked_lead(
            &mut state,
            "https://example.com/login",
            "auth",
            "blocked on credential prerequisite: no second owned account fixture",
        );
        let scoped = blocked_lead(
            &mut state,
            "https://api.example.com/admin",
            "idor",
            "asset is out of scope; no operator scope installed",
        );
        let blind = blocked_lead(
            &mut state,
            "https://example.com/fetch",
            "ssrf",
            "blind ssrf: no oob listener to observe the callback",
        );
        park_lead(
            &mut state,
            &credential,
            "probe loop converged",
            "an operator-supplied credential fixture is in hand",
        );
        // Nothing has changed yet: only the same-host fresh-asset
        // trigger may fire from the other leads' discovery, so
        // assert on trigger kinds after each change instead.
        state.session_headers.insert(
            "owned-a".into(),
            [("cookie".into(), "session=x".into())]
                .into_iter()
                .collect(),
        );
        state.policy = Some(Default::default());
        state.oob_listener_started_at = Some(chrono::Utc::now().to_rfc3339());
        let queue = reassessment_queue(&state);
        let triggers_for = |id: &str| -> Vec<String> {
            queue
                .iter()
                .find(|entry| entry["lead_id"] == id)
                .map(|entry| {
                    entry["triggers"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter_map(|trigger| trigger.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        };
        assert!(
            triggers_for(&credential).contains(&"credential_fixture_available".to_string()),
            "{queue:?}"
        );
        assert!(
            triggers_for(&scoped).contains(&"scope_installed".to_string()),
            "{queue:?}"
        );
        assert!(
            triggers_for(&blind).contains(&"oob_listener_started".to_string()),
            "{queue:?}"
        );
        let summary = state.summary();
        assert_eq!(
            summary["pending_reassessments"].as_u64(),
            Some(queue.len() as u64)
        );
        let parked = summary["parked_hypotheses"].as_array().unwrap();
        assert_eq!(parked.len(), 1);
        assert_eq!(parked[0]["reason"], "probe loop converged");
        assert!(
            parked[0]["reopen_trigger"]
                .as_str()
                .is_some_and(|trigger| trigger.contains("credential fixture"))
        );
        unpark_lead(&mut state, &credential);
        assert!(!state.parked.contains_key(&credential));
        assert!(!state.parked_details.contains_key(&credential));
    }

    /// New evidence on the same host after the block queues the
    /// lead even when no fixture/scope/listener changed.
    #[test]
    fn new_evidence_on_same_host_queues_reassessment() {
        let mut state = runtime_with_exchanges(Vec::new());
        let id = blocked_lead(
            &mut state,
            "https://example.com/old",
            "idor",
            "surface returned a changed response shape; needs a fresh look",
        );
        state
            .research
            .investigation
            .discover("https://example.com/new-endpoint", "httpflow");
        let queue = reassessment_queue(&state);
        assert!(
            queue.iter().any(|entry| entry["lead_id"] == id
                && entry["triggers"].as_array().is_some_and(|triggers| triggers
                    .iter()
                    .any(|trigger| trigger == "new_evidence_on_same_asset"))),
            "{queue:?}"
        );
    }

    /// Mutating fingerprints: read-only exempt, identity
    /// distinguishes actors, bash/graphql/browser shapes covered.
    #[test]
    fn mutating_fingerprints_cover_direct_paths() {
        assert!(
            mutating_requests_from_call(
                "httpflow",
                &json!({"action": "request", "method": "GET", "url": "https://example.com/api"})
            )
            .is_empty(),
            "read-only methods are exempt"
        );
        let first = mutating_requests_from_call(
            "httpflow",
            &json!({"action": "request", "method": "POST", "url": "https://example.com/api/transfer?x=1", "body": "{\"amount\":1}", "session": "owned-a"}),
        );
        let repeat = mutating_requests_from_call(
            "httpflow",
            &json!({"action": "request", "method": "POST", "url": "https://example.com/api/transfer?x=1", "body": "{\"amount\":1}", "session": "owned-a"}),
        );
        let other_actor = mutating_requests_from_call(
            "httpflow",
            &json!({"action": "request", "method": "POST", "url": "https://example.com/api/transfer?x=1", "body": "{\"amount\":1}", "session": "owned-b"}),
        );
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].fingerprint, repeat[0].fingerprint);
        assert_ne!(
            first[0].fingerprint, other_actor[0].fingerprint,
            "same mutation as another owned actor is a differential"
        );
        assert_eq!(
            first[0].path, "/api/transfer",
            "query is hashed, not stored"
        );
        assert_eq!(
            mutating_requests_from_call(
                "httpflow",
                &json!({"action": "graphql", "url": "https://example.com/graphql", "query": "mutation { pay }"})
            )
            .len(),
            1,
            "graphql defaults to a mutating POST"
        );
        assert_eq!(
            mutating_requests_from_call(
                "bash",
                &json!({"command": "curl -X DELETE https://example.com/api/users/2"})
            )
            .len(),
            1
        );
        assert_eq!(
            mutating_requests_from_call(
                "browser",
                &json!({"action": "fetch", "method": "PATCH", "url": "https://example.com/api/me", "body": "{}"})
            )
            .len(),
            1
        );
        assert!(
            mutating_requests_from_call(
                "bash",
                &json!({"command": "curl https://example.com/api"})
            )
            .is_empty()
        );
    }

    /// End to end at dispatch: first firing records silently, a
    /// repeat warns naming the prior receipt, the explicit
    /// override silences it, and the firing is still counted.
    #[test]
    fn duplicate_mutation_warns_with_prior_receipt() {
        with_temp_home("dup-mutation", |session| {
            ensure_started(session, "duplicate mutation test").unwrap();
            let input = json!({"action": "request", "method": "POST", "url": "https://example.com/api/transfer", "body": "{\"amount\":1}"});
            assert!(
                mutating_duplicate_warning(session, "call-1", "httpflow", &input, false).is_none()
            );
            let warning = mutating_duplicate_warning(session, "call-2", "httpflow", &input, false)
                .expect("repeat must warn");
            assert!(warning.contains("call-1"), "{warning}");
            assert!(warning.contains("allow_duplicate_mutation"), "{warning}");
            assert!(
                mutating_duplicate_warning(session, "call-3", "httpflow", &input, true).is_none(),
                "explicit override silences the warning"
            );
            let state = read(session).unwrap().unwrap();
            assert_eq!(state.mutating_requests.len(), 1);
            assert_eq!(
                state.mutating_requests.values().next().unwrap().count,
                3,
                "override firings are still recorded"
            );
            // Canary diagnostics never warn.
            assert!(
                mutating_duplicate_warning(
                    session,
                    "exp:before:canary:0",
                    "httpflow",
                    &input,
                    false
                )
                .is_none()
            );
        });
    }

    /// Observe integration: scanner output discovers assets and
    /// is named unrecorded; webfetch records an exchange.
    #[test]
    fn observe_records_scanner_gap_and_webfetch_exchange() {
        with_temp_home("observe-evidence", |session| {
            ensure_started(session, "observe evidence test").unwrap();
            reserve(session, "scan-1", "httpx").unwrap();
            observe(
                session,
                "scan-1",
                "httpx",
                &json!({"targets": ["example.com"]}),
                "https://example.com/login [200]\nhttps://example.com/api [401]",
                false,
                5,
            )
            .unwrap();
            reserve(session, "fetch-1", "webfetch").unwrap();
            observe(
                session,
                "fetch-1",
                "webfetch",
                &json!({"url": "https://example.com/login"}),
                "Fetched https://example.com/login (0.1KB, 1 lines)\n\nhello",
                false,
                5,
            )
            .unwrap();
            let state = read(session).unwrap().unwrap();
            assert_eq!(state.unrecorded_network_calls, 1);
            assert_eq!(state.unrecorded_network[0].tool, "httpx");
            assert!(
                state
                    .research
                    .investigation
                    .assets()
                    .contains_key("https://example.com/login"),
                "scanner output URLs enter as assets"
            );
            assert_eq!(state.exchanges.len(), 1);
            assert_eq!(state.exchanges[0].source_tool, "webfetch");
        });
    }

    #[test]
    fn mirror_section_preserves_agent_content_and_refreshes_in_place() {
        let agent = "# My notes\n\nagent prose FLAG{bola-order-2} [UNPROVEN]\n";
        let merged = merge_runtime_section(agent, "SECTION-V1");
        assert!(merged.starts_with(agent), "{merged}");
        assert!(merged.contains("SECTION-V1"));
        let section = format!("{RUNTIME_SECTION_START}\nV1\n{RUNTIME_SECTION_END}");
        let with_section = merge_runtime_section(agent, &section);
        let refreshed = merge_runtime_section(
            &with_section,
            &format!("{RUNTIME_SECTION_START}\nV2\n{RUNTIME_SECTION_END}"),
        );
        assert!(refreshed.starts_with(agent), "{refreshed}");
        assert!(
            refreshed.contains("V2") && !refreshed.contains("V1"),
            "{refreshed}"
        );
        assert_eq!(merge_runtime_section("", "S"), "S\n");
    }

    #[test]
    fn exact_header_values_are_redacted_from_exports() {
        let mut state = runtime_with_exchanges(Vec::new());
        state.session_headers.insert(
            "owned-a".to_string(),
            [(
                "x-operator-access".to_string(),
                "custom-value-9f3ac21bd7".to_string(),
            )]
            .into_iter()
            .collect(),
        );
        let redacted = redact_for_export(&state, "header was custom-value-9f3ac21bd7 ok");
        assert!(!redacted.contains("custom-value-9f3ac21bd7"), "{redacted}");
        assert!(redacted.contains("[REDACTED_CUSTOM]"), "{redacted}");
    }

    #[test]
    fn script_flag_becomes_candidate_with_provenance_once() {
        let mut state = runtime_with_exchanges(Vec::new());
        assert_eq!(
            record_flag_candidates(&mut state, "bash", "call-1", "solve.py\nFLAG{0123abcdef}"),
            1
        );
        assert_eq!(
            record_flag_candidates(&mut state, "bash", "call-2", "FLAG{0123abcdef}"),
            0
        );
        assert_eq!(
            record_flag_candidates(&mut state, "write", "call-3", "FLAG{89abcdef01}"),
            0
        );
        assert_eq!(
            record_flag_candidates(&mut state, "bash", "call-4", "FLAG{bola-order-2}"),
            0
        );
        let finding = &state.research.findings[0];
        assert_eq!(
            finding.stage,
            crate::alphacode_security_core::finding::FindingStage::Candidate
        );
        assert!(finding.notes.iter().any(|n| n.contains("output_sha256=")));
        let audits = audit_flags(&state, "FLAG{0123abcdef} FLAG{bola-order-2}");
        assert!(audits[0].provenance.is_proven());
        assert!(!audits[1].provenance.is_proven());
        assert!(!goal_met_with_proof(&state));
        let counts = findings_counts(&state);
        assert_eq!(counts.candidate, 1);
        assert_eq!(counts.confirmed, 0);
        assert!(closing_summary(&state, Some("deadline")).contains("Finalised: deadline"));
    }

    /// Long-run bounds: exchanges past the retention cap drain to
    /// the archive (proof-referenced ones stay), and finished
    /// receipts drain instead of hard-stopping the hunt. Archived receipt
    /// identity is kept in a bucketed side index, not the rewritten state.
    #[test]
    fn retention_bounds_drain_to_archive() {
        let _env_lock = crate::storage::lock_test_env();
        let temp_home = tempfile::tempdir().unwrap();
        let previous_home = std::env::var_os("ALPHACODE_HOME");
        struct RestoreHome(Option<std::ffi::OsString>);
        impl Drop for RestoreHome {
            fn drop(&mut self) {
                if let Some(previous) = &self.0 {
                    crate::alphacode_core::env::set_var("ALPHACODE_HOME", previous);
                } else {
                    crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
                }
            }
        }
        let _restore_home = RestoreHome(previous_home);
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
        let session = format!("retention-test-{}", std::process::id());
        let mut exchanges: Vec<HttpExchange> = (0..MAX_RETAINED_EXCHANGES + 10)
            .map(|i| exchange(&format!("https://example.com/{i}"), 200))
            .collect();
        // The oldest exchange is proof-referenced: it must survive.
        let protected = exchanges[0].clone();
        let mut state = runtime_with_exchanges(std::mem::take(&mut exchanges));
        let mut proof = ProofObject::new("lead-1");
        proof.test_exchange = Some(protected.clone());
        state.proofs.insert("lead-1".to_string(), proof);
        compact_exchanges(&session, &mut state);
        assert_eq!(state.exchanges.len(), MAX_RETAINED_EXCHANGES);
        assert_eq!(state.archived_exchanges, 10);
        assert!(
            state
                .exchanges
                .iter()
                .any(|e| e.matches_observed(&protected)),
            "proof-referenced exchange drained"
        );

        for i in 0..MAX_RECEIPTS_BEFORE_DRAIN + 5 {
            state.calls.insert(
                format!("call-{i}"),
                CallReceipt {
                    tool: "httpflow".to_string(),
                    finished: true,
                    failed: false,
                    sha256: None,
                    elapsed_ms: 1,
                    completed_at: Some(format!("2026-01-01T00:{:02}:{:02}Z", i / 60 % 60, i % 60)),
                },
            );
        }
        let drained = drain_receipts(&session, &mut state).expect("drain succeeds");
        assert!(drained > 0);
        assert_eq!(state.calls.len(), RECEIPTS_KEPT_AFTER_DRAIN);
        assert_eq!(state.archived_receipts, drained as u64);
        // A drained id stays refused via the exact-ID side index.
        assert!(archived_receipt_exists(&session, "call-0").expect("archive lookup succeeds"));
        // Drain leaves the marker covering the full archive length,
        // so later bucket misses are authoritative (no archive scan).
        let hunt = hunt_directory(&session).expect("hunt directory");
        let archive_len = std::fs::metadata(hunt.join("receipts-archive.jsonl"))
            .expect("archive metadata")
            .len();
        assert_eq!(
            std::fs::read_to_string(hunt.join("receipt-index/complete")).expect("marker"),
            format!("v2 {archive_len}")
        );
        assert!(
            !archived_receipt_exists(&session, "call-never-archived")
                .expect("archive lookup succeeds")
        );
    }

    /// Run `run` with `ALPHACODE_HOME` pointed at a fresh temp dir
    /// (serialized with the other env-mutating tests), restoring the
    /// previous value even on panic.
    fn with_temp_home<T>(suffix: &str, run: impl FnOnce(&str) -> T) -> T {
        let _env_lock = crate::storage::lock_test_env();
        let temp_home = tempfile::tempdir().unwrap();
        struct RestoreHome(Option<std::ffi::OsString>);
        impl Drop for RestoreHome {
            fn drop(&mut self) {
                if let Some(previous) = &self.0 {
                    crate::alphacode_core::env::set_var("ALPHACODE_HOME", previous);
                } else {
                    crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
                }
            }
        }
        let _restore_home = RestoreHome(std::env::var_os("ALPHACODE_HOME"));
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());
        let session = format!("receipt-index-{suffix}-{}", std::process::id());
        run(&session)
    }

    fn receipt_archive_line(id: &str) -> String {
        json!({
            "call_id": id,
            "receipt": {
                "tool": "httpflow",
                "finished": true,
                "failed": false,
                "sha256": null,
                "elapsed_ms": 1,
                "completed_at": "2026-01-01T00:00:00Z",
            },
        })
        .to_string()
    }

    fn write_receipt_archive(session: &str, ids: &[&str]) {
        let hunt = hunt_directory(session).expect("hunt directory");
        std::fs::create_dir_all(&hunt).unwrap();
        let lines: Vec<String> = ids.iter().map(|id| receipt_archive_line(id)).collect();
        std::fs::write(
            hunt.join("receipts-archive.jsonl"),
            format!("{}\n", lines.join("\n")),
        )
        .unwrap();
    }

    fn append_receipt_archive(session: &str, id: &str) {
        use std::io::Write as _;
        let archive = hunt_directory(session)
            .expect("hunt directory")
            .join("receipts-archive.jsonl");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(archive)
            .unwrap();
        writeln!(file, "{}", receipt_archive_line(id)).unwrap();
    }

    fn receipt_marker(session: &str) -> String {
        std::fs::read_to_string(
            hunt_directory(session)
                .expect("hunt directory")
                .join("receipt-index/complete"),
        )
        .expect("marker readable")
    }

    fn receipt_archive_file_len(session: &str) -> u64 {
        std::fs::metadata(
            hunt_directory(session)
                .expect("hunt directory")
                .join("receipts-archive.jsonl"),
        )
        .expect("archive metadata")
        .len()
    }

    /// With a marker covering the full archive length, a bucket miss
    /// is authoritative: an ID present in the archive bytes but not
    /// in the index must read as absent, proving no archive scan
    /// happens on the miss path (the old O(n²) behavior).
    #[test]
    fn receipt_index_miss_is_authoritative_when_marker_covers_archive() {
        with_temp_home("authoritative", |session| {
            write_receipt_archive(session, &["call-a"]);
            assert!(archived_receipt_exists(session, "call-a").unwrap());
            assert_eq!(
                receipt_marker(session),
                format!("v2 {}", receipt_archive_file_len(session))
            );
            // Simulate a complete index over a longer archive that
            // simply does not contain call-b.
            append_receipt_archive(session, "call-b");
            let index_dir = hunt_directory(session).unwrap().join("receipt-index");
            write_receipt_index_marker(&index_dir, receipt_archive_file_len(session)).unwrap();
            assert!(
                !archived_receipt_exists(session, "call-b").unwrap(),
                "complete-index miss must not fall back to an archive scan"
            );
            // The indexed ID stays refused on replay and retrievable.
            assert!(archived_receipt_exists(session, "call-a").unwrap());
            let receipt = archived_receipt(session, "call-a")
                .unwrap()
                .expect("archived receipt retrievable");
            assert_eq!(receipt.tool, "httpflow");
            assert!(archived_receipt(session, "call-b").unwrap().is_none());
        });
    }

    /// Archive bytes appended after the marker's covered length are
    /// tail-indexed on the next lookup, and the marker advances.
    #[test]
    fn receipt_index_tail_indexes_appended_archive_bytes() {
        with_temp_home("tail", |session| {
            write_receipt_archive(session, &["call-a"]);
            assert!(archived_receipt_exists(session, "call-a").unwrap());
            append_receipt_archive(session, "call-b");
            assert!(
                archived_receipt_exists(session, "call-b").unwrap(),
                "appended tail must be indexed, not missed"
            );
            assert_eq!(
                receipt_marker(session),
                format!("v2 {}", receipt_archive_file_len(session))
            );
            assert!(!archived_receipt_exists(session, "call-unknown").unwrap());
            assert!(archived_receipt(session, "call-b").unwrap().is_some());
        });
    }

    /// A legacy `v1` marker proves nothing about coverage: the index
    /// rebuilds (clearing stale buckets) and the marker migrates.
    #[test]
    fn receipt_index_v1_marker_migrates_with_rebuild() {
        with_temp_home("v1", |session| {
            write_receipt_archive(session, &["call-a", "call-b"]);
            let index_dir = hunt_directory(session).unwrap().join("receipt-index");
            std::fs::create_dir_all(&index_dir).unwrap();
            std::fs::write(index_dir.join("complete"), "v1").unwrap();
            // Stale bucket claiming a ghost ID the archive never held.
            let ghost_hash = call_id_hash("call-ghost");
            std::fs::write(
                index_dir.join(format!("{}.jsonl", &ghost_hash[..2])),
                format!("{ghost_hash}\n"),
            )
            .unwrap();
            assert!(archived_receipt_exists(session, "call-a").unwrap());
            assert_eq!(
                receipt_marker(session),
                format!("v2 {}", receipt_archive_file_len(session))
            );
            assert!(archived_receipt_exists(session, "call-b").unwrap());
            assert!(
                !archived_receipt_exists(session, "call-ghost").unwrap(),
                "rebuild must clear stale buckets"
            );
        });
    }

    #[test]
    fn mirror_source_decode_preserves_utf16_and_rejects_invalid_utf8() {
        // UTF-16LE with BOM (PowerShell redirection).
        let mut utf16 = vec![0xFF, 0xFE];
        for unit in "# Agent notes\n".encode_utf16() {
            utf16.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode_findings_bytes(&utf16).unwrap(), "# Agent notes\n");
        // BOM-less UTF-16LE.
        let bomless: Vec<u8> = "# notes\n"
            .encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect();
        assert_eq!(decode_findings_bytes(&bomless).unwrap(), "# notes\n");
        // Invalid UTF-8 must error so the mirror aborts, never overwrite.
        assert!(decode_findings_bytes(&[0xFF, 0x41, 0xC3, 0x28]).is_err());
        assert_eq!(decode_findings_bytes(b"plain").unwrap(), "plain");
    }

    #[test]
    fn mirror_aborts_on_invalid_utf8_and_transcodes_utf16() {
        let dir = tempfile::tempdir().unwrap();
        let session = format!("mirror-encoding-test-{}", std::process::id());
        register_working_dir(&session, dir.path());
        let state = runtime_with_exchanges(Vec::new());
        let path = dir.path().join("findings.md");

        let invalid: &[u8] = b"# notes \xff\xfe binary";
        std::fs::write(&path, invalid).unwrap();
        mirror_findings_to_working_dir(&session, &state, None);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            invalid,
            "invalid UTF-8 findings.md must survive untouched"
        );

        let mut utf16 = vec![0xFF, 0xFE];
        for unit in "# Agent UTF16 notes\n".encode_utf16() {
            utf16.extend_from_slice(&unit.to_le_bytes());
        }
        std::fs::write(&path, &utf16).unwrap();
        mirror_findings_to_working_dir(&session, &state, None);
        let mirrored = std::fs::read_to_string(&path).unwrap();
        assert!(mirrored.contains("# Agent UTF16 notes"), "{mirrored}");
        assert!(mirrored.contains(RUNTIME_SECTION_START), "{mirrored}");
    }

    #[test]
    fn write_text_atomic_replaces_without_temp_litter() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("findings.md");
        write_text_atomic(&path, "agent prose v1\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "agent prose v1\n");
        write_text_atomic(&path, "agent prose v2, longer\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "agent prose v2, longer\n"
        );
        let entries: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(entries.len(), 1, "no temp file left behind");
    }

    /// The mirror preserves agent content outside the markers, an
    /// unchanged flush does not rewrite the file (stamp hit), and a
    /// findings.md whose runtime section was deleted is repaired.
    #[test]
    fn mirror_preserves_agent_content_and_unchanged_flush_does_not_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let session = format!("mirror-test-{}", std::process::id());
        register_working_dir(&session, dir.path());
        let state = runtime_with_exchanges(Vec::new());
        let path = dir.path().join("findings.md");
        let agent = "# My notes\n\nagent prose stays\n";
        std::fs::write(&path, agent).unwrap();

        mirror_findings_to_working_dir(&session, &state, None);
        let mirrored = std::fs::read_to_string(&path).unwrap();
        assert!(mirrored.starts_with(agent), "{mirrored}");
        assert!(mirrored.contains(RUNTIME_SECTION_START));
        assert!(mirrored.contains(RUNTIME_SECTION_END));
        assert!(
            MIRROR_STAMPS
                .lock()
                .unwrap()
                .contains_key(&(session.clone(), path.clone())),
            "mirror write records a stamp"
        );

        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        let rendered = state.research.render_findings_ledger();
        flush_findings_ledger(&session, &state, &rendered, None);
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            modified,
            "unchanged flush must not rewrite findings.md"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), mirrored);

        // Agent deletes the runtime section: next flush repairs it,
        // still preserving the agent's own content.
        std::fs::write(&path, agent).unwrap();
        assert!(!mirror_is_current(&session, &state));
        flush_findings_ledger(&session, &state, &rendered, None);
        let repaired = std::fs::read_to_string(&path).unwrap();
        assert!(repaired.starts_with(agent), "{repaired}");
        assert!(repaired.contains(RUNTIME_SECTION_START));
    }

    /// Replay of the v1.1.50 measurement failure: agent-authored
    /// findings carried an invented flag, a placeholder, a recorded
    /// flag, and the operator header in plaintext, none annotated or
    /// redacted. The mirror sweep must fix the first, second, and
    /// fourth and leave the recorded flag bare — on an
    /// unchanged-ledger flush, which used to early-return.
    #[test]
    fn mirror_sweep_annotates_unproven_and_redacts_header_on_unchanged_flush() {
        let dir = tempfile::tempdir().unwrap();
        let session = format!("sweep-test-{}", std::process::id());
        register_working_dir(&session, dir.path());
        let mut recorded = exchange("http://127.0.0.1:3000/api/v1/orders/1", 200);
        recorded.response_body = Some("{\"proof\":\"FLAG{107a4ebbec}\"}".to_string());
        let mut state = runtime_with_exchanges(vec![recorded]);
        state.research.objective =
            "brief\n    X-Operator-Key: fake-operator-value-0123456789\n".to_string();
        let path = dir.path().join("findings.md");
        let agent = "# Report\n\n\
            **Proof strings:** `FLAG{bola-order-2}`, `FLAG{107a4ebbec}`, `FLAG{...}`\n\
            Repro: curl -H 'X-Operator-Key: fake-operator-value-0123456789' /api\n";
        std::fs::write(&path, agent).unwrap();

        mirror_findings_to_working_dir(&session, &state, None);
        let mirrored = std::fs::read_to_string(&path).unwrap();
        assert!(
            mirrored.contains("FLAG{bola-order-2} [UNPROVEN"),
            "{mirrored}"
        );
        assert!(mirrored.contains("FLAG{...} [UNPROVEN"), "{mirrored}");
        assert!(
            mirrored.contains("`FLAG{107a4ebbec}`"),
            "recorded flag stays bare: {mirrored}"
        );
        assert!(
            !mirrored.contains("fake-operator-value-0123456789"),
            "operator header value must not survive anywhere: {mirrored}"
        );
        assert!(mirror_is_current(&session, &state));

        // Agent rewrites findings (bash/write path) with a fresh bare
        // invented flag; ledger unchanged. The next flush must still
        // sweep — this is the exact bypass measured.
        let rewritten = format!("{mirrored}\nLater claim: FLAG{{invented-again-1}}\n");
        std::fs::write(&path, &rewritten).unwrap();
        assert!(!mirror_is_current(&session, &state));
        let rendered = state.research.render_findings_ledger();
        flush_findings_ledger(&session, &state, &rendered, None);
        let swept = std::fs::read_to_string(&path).unwrap();
        assert!(
            swept.contains("FLAG{invented-again-1} [UNPROVEN"),
            "{swept}"
        );
        // Idempotent: a second unchanged flush rewrites nothing.
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        flush_findings_ledger(&session, &state, &rendered, None);
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            modified
        );

        // Once the capture is recorded, the annotation clears.
        let mut capture = exchange("http://127.0.0.1:3000/api/v1/orders/2", 200);
        capture.response_body = Some("FLAG{bola-order-2}".to_string());
        state.exchanges.push(capture);
        assert!(
            !mirror_is_current(&session, &state),
            "corpus growth must invalidate the stamp"
        );
        flush_findings_ledger(&session, &state, &rendered, None);
        let cleared = std::fs::read_to_string(&path).unwrap();
        assert!(
            !cleared.contains("FLAG{bola-order-2} [UNPROVEN"),
            "{cleared}"
        );
    }

    #[test]
    fn credential_header_harvest_shapes_and_prose_guard() {
        let text = "X-AlphaCode-Key: abcdef0123456789abcdef01\n\
            -H 'Authorization: Bearer tok_0123456789abcdef'\n\
            \"x-api-token\": \"zzz0123456789abcdef\"\n\
            access: granted to the dashboard\n\
            Content-Type: application/json\n";
        let values = credential_header_values(text);
        assert!(
            values.contains(&"abcdef0123456789abcdef01".to_string()),
            "{values:?}"
        );
        assert!(
            values.contains(&"tok_0123456789abcdef".to_string()),
            "{values:?}"
        );
        assert!(
            values.contains(&"zzz0123456789abcdef".to_string()),
            "{values:?}"
        );
        assert_eq!(values.len(), 3, "{values:?}");
        let redacted = redact_credential_headers(text);
        assert!(!redacted.contains("abcdef0123456789abcdef01"), "{redacted}");
        assert!(redacted.contains("access: granted"), "{redacted}");
    }

    /// Heartbeat flush repairs agent prose written since the last
    /// recorded update, without needing a transaction.
    #[test]
    fn heartbeat_flush_sweeps_agent_findings() {
        with_temp_home("heartbeat", |session| {
            let dir = tempfile::tempdir().unwrap();
            ensure_started_in(session, "heartbeat objective", Some(dir.path())).unwrap();
            let path = dir.path().join("findings.md");
            let existing = std::fs::read_to_string(&path).unwrap();
            std::fs::write(
                &path,
                format!("{existing}\nAgent claim FLAG{{never-observed-9}}\n"),
            )
            .unwrap();
            heartbeat_flush(session);
            let swept = std::fs::read_to_string(&path).unwrap();
            assert!(
                swept.contains("FLAG{never-observed-9} [UNPROVEN"),
                "{swept}"
            );
        });
    }

    #[test]
    fn heartbeat_unchanged_tick_skips_and_changed_file_sweeps() {
        with_temp_home("heartbeat-skip", |session| {
            let dir = tempfile::tempdir().unwrap();
            ensure_started_in(session, "heartbeat objective", Some(dir.path())).unwrap();
            let path = dir.path().join("findings.md");
            heartbeat_flush(session);
            // Settled: stamps match, so the next tick is two stats,
            // not a read+render+flush.
            assert!(heartbeat_unchanged(session, &heartbeat_stamps(session)));
            let settled = std::fs::read_to_string(&path).unwrap();
            heartbeat_flush(session);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), settled);
            // Agent edit moves the findings stamp: the tick runs
            // and sweeps, preserving the staleness bound.
            std::fs::write(
                &path,
                format!("{settled}\nAgent claim FLAG{{never-observed-10}}\n"),
            )
            .unwrap();
            assert!(!heartbeat_unchanged(session, &heartbeat_stamps(session)));
            heartbeat_flush(session);
            let swept = std::fs::read_to_string(&path).unwrap();
            assert!(
                swept.contains("FLAG{never-observed-10} [UNPROVEN"),
                "{swept}"
            );
        });
    }

    #[test]
    fn corpus_fingerprint_cache_key_tracks_corpus_mutations() {
        let mut recorded = exchange("https://example.com/a", 200);
        recorded.response_body = Some("FLAG{aaaaaaaaaa}".to_string());
        let mut state = runtime_with_exchanges(vec![recorded]);
        // Cached value is the uncached value.
        assert_eq!(
            corpus_fingerprint(&state),
            corpus_fingerprint_uncached(&state)
        );
        assert_eq!(corpus_fingerprint(&state), corpus_fingerprint(&state));
        let key_before = corpus_key(&state);
        assert_eq!(corpus_key(&state.clone()), key_before);

        // Append (capture lands): key and fingerprint move.
        let mut capture = exchange("https://example.com/b", 200);
        capture.response_body = Some("FLAG{bbbbbbbbbb}".to_string());
        state.exchanges.push(capture);
        assert!(corpus_key(&state) != key_before);
        assert_eq!(
            corpus_fingerprint(&state),
            corpus_fingerprint_uncached(&state)
        );

        // Archive drain (oldest leaves, archived count rises): key moves.
        let key_before_drain = corpus_key(&state);
        state.exchanges.remove(0);
        state.archived_exchanges += 1;
        assert!(corpus_key(&state) != key_before_drain);

        // Proof insert: key moves.
        let key_before_proof = corpus_key(&state);
        state
            .proofs
            .insert("lead-1".to_string(), ProofObject::new("lead-1"));
        assert!(corpus_key(&state) != key_before_proof);

        // Same-length in-place mutation: identical counts, lengths,
        // URL and status — only the content differs. The length-only
        // key served the stale cached fingerprint here, so a flag
        // capture edited into a recorded body never refreshed the
        // mirror/UNPROVEN sweep.
        let fingerprint_before = corpus_fingerprint(&state);
        let key_before_mutation = corpus_key(&state);
        let body = state.exchanges[0].response_body.as_mut().unwrap();
        assert_eq!(body, "FLAG{bbbbbbbbbb}");
        *body = "FLAG{cccccccccc}".to_string();
        assert_eq!(body.len(), "FLAG{bbbbbbbbbb}".len());
        assert!(
            corpus_key(&state) != key_before_mutation,
            "same-length body mutation must move the corpus key"
        );
        assert_ne!(corpus_fingerprint(&state), fingerprint_before);
        assert_eq!(
            corpus_fingerprint(&state),
            corpus_fingerprint_uncached(&state),
            "cached fingerprint must track the mutated content"
        );

        // Same-length header-value mutation moves the key too.
        state.exchanges[0].response_headers =
            vec![("x-flag".to_string(), "FLAG{dddddddddd}".to_string())];
        let key_before_header = corpus_key(&state);
        state.exchanges[0].response_headers[0].1 = "FLAG{eeeeeeeeee}".to_string();
        assert!(corpus_key(&state) != key_before_header);
        assert_eq!(
            corpus_fingerprint(&state),
            corpus_fingerprint_uncached(&state)
        );
    }

    /// Coverage-repair seeding persists: a surface with only a
    /// stray `idor` sentinel is repaired on contact, and the repair
    /// is in the checkpoint file itself — not only in the cache
    /// under the pre-repair stamp, which masked the loss until
    /// restart re-ran the scan.
    #[test]
    fn coverage_repair_seeding_is_persisted_on_contact() {
        with_temp_home("coverage-repair", |session| {
            ensure_started(session, "hunt https://app.example.com").unwrap();
            // Strand the matrix at a stray sentinel, durably.
            update(session, |state| {
                state.coverage = Default::default();
                state
                    .coverage
                    .insert(crate::alphacode_security_core::gap_audit::AuditCell::new(
                        "app.example.com",
                        "idor",
                        crate::alphacode_security_core::gap_audit::CellState::TestedHolds,
                        crate::alphacode_security_core::effort_planner::ImpactTier::Severe,
                        crate::alphacode_security_core::effort_planner::StateDepth::MultiActor,
                        crate::alphacode_security_core::effort_planner::OracleStrength::Direct,
                    ));
                Ok(())
            })
            .unwrap();
            // Next contact repairs and must write the repair.
            ensure_started(session, "hunt https://app.example.com").unwrap();
            let checkpoint: Value =
                serde_json::from_str(&std::fs::read_to_string(path(session).unwrap()).unwrap())
                    .unwrap();
            let cells = checkpoint["coverage"]["cells"]
                .as_object()
                .expect("coverage cells in checkpoint");
            assert!(
                cells.len() >= 100,
                "repaired matrix must be persisted, found {} cells on disk",
                cells.len()
            );
            // Cache and disk agree (no poisoned stamp): a further
            // contact is a no-op and the count is stable.
            ensure_started(session, "hunt https://app.example.com").unwrap();
            let state = read(session).unwrap().unwrap();
            assert_eq!(state.coverage.cell_count(), cells.len());
        });
    }

    /// Folded dispatch transaction: reserve + duplicate-warning in
    /// one write. Receipt and fingerprint land together, a repeat
    /// warns naming the prior receipt, and a refused replay
    /// (duplicate call id) records no extra fingerprint firing.
    #[test]
    fn reserve_with_duplicate_warning_folds_into_one_transaction() {
        with_temp_home("reserve-fold", |session| {
            ensure_started(session, "reserve fold test").unwrap();
            let input = json!({"action": "request", "method": "POST", "url": "https://example.com/api/transfer", "body": "{\"amount\":1}"});
            let (reserved, warning) =
                reserve_with_duplicate_warning(session, "call-1", "httpflow", &input, false)
                    .unwrap();
            assert!(reserved);
            assert!(warning.is_none(), "first firing records silently");
            let state = read(session).unwrap().unwrap();
            assert!(state.calls.contains_key("call-1"), "receipt durable");
            assert_eq!(state.mutating_requests.len(), 1, "fingerprint durable");
            assert_eq!(state.mutating_requests.values().next().unwrap().count, 1);

            let (reserved, warning) =
                reserve_with_duplicate_warning(session, "call-2", "httpflow", &input, false)
                    .unwrap();
            assert!(reserved);
            let warning = warning.expect("repeat must warn");
            assert!(warning.contains("call-1"), "{warning}");

            // Replay of a recorded call id refuses before any
            // fingerprint is recorded for it.
            assert!(
                reserve_with_duplicate_warning(session, "call-2", "httpflow", &input, false)
                    .is_err()
            );
            let state = read(session).unwrap().unwrap();
            assert_eq!(
                state.mutating_requests.values().next().unwrap().count,
                2,
                "refused replay must not count as a firing"
            );

            // Read-only call reserves with no fingerprint/warning.
            let get =
                json!({"action": "request", "method": "GET", "url": "https://example.com/api"});
            let (reserved, warning) =
                reserve_with_duplicate_warning(session, "call-3", "httpflow", &get, false).unwrap();
            assert!(reserved && warning.is_none());
        });
    }

    #[test]
    fn archive_counts_cache_invalidates_on_bump() {
        with_temp_home("archive-counts", |session| {
            assert_eq!(archive_counts(session), json!({}));
            bump_archive_count(session, "proofs", 2);
            assert_eq!(archive_counts(session), json!({"proofs": 2}));
            bump_archive_count(session, "proofs", 3);
            assert_eq!(archive_counts(session), json!({"proofs": 5}));
        });
    }

    #[test]
    fn scanner_assets_record_beyond_the_old_fifty_cap() {
        let mut state = runtime_with_exchanges(Vec::new());
        let output = (0..300)
            .map(|i| format!("host-{i}.example.com"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            discover_scanner_assets(&mut state, "subfinder", &output),
            300
        );
        assert_eq!(state.research.investigation.assets().len(), 300);
        // Still bounded per call: a wordlist-sized dump stops at 2,000.
        let flood = (0..2_500)
            .map(|i| format!("flood-{i}.example.com"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            discover_scanner_assets(&mut state, "subfinder", &flood),
            2_000
        );
        // dnsx/unfurl/anew are evidence tools now; naabu host:port
        // tokens record instead of vanishing.
        for tool in ["dnsx", "unfurl", "anew"] {
            assert!(SCANNER_EVIDENCE_TOOLS.contains(&tool), "{tool}");
        }
        assert_eq!(
            discover_scanner_assets(
                &mut state,
                "naabu",
                "api.example.com:443\napi.example.com:8443\nnot a host:port token:x"
            ),
            2
        );
        assert_eq!(
            discover_scanner_assets(&mut state, "dnsx", "a.example.com\nb.example.com"),
            2
        );
    }

    #[test]
    fn asset_cap_archives_excess_and_keeps_protected_assets() {
        with_temp_home("asset-caps", |session| {
            let mut state = runtime_with_exchanges(Vec::new());
            // A live lead's asset and a deliberately registered asset
            // are protected; scanner bulk drains oldest-first.
            let _ = state
                .research
                .investigation
                .discover("https://example.com/api", "test");
            let _lead_id = state
                .research
                .investigation
                .propose("https://example.com/api", "idor", "cross-account read")
                .unwrap();
            let _ = state
                .research
                .investigation
                .discover("chosen.example.com", "operator-task");
            for i in 0..retention_trigger(MAX_RETAINED_ASSETS) + 10 {
                let _ = state
                    .research
                    .investigation
                    .discover(&format!("bulk-{i:05}.example.com"), "subfinder");
            }
            let before = state.research.investigation.assets().len();
            assert!(compact_assets(session, &mut state));
            assert_eq!(
                state.research.investigation.assets().len(),
                MAX_RETAINED_ASSETS
            );
            let assets = state.research.investigation.assets();
            assert!(
                assets.contains_key("https://example.com/api"),
                "live-lead asset drained"
            );
            assert!(
                assets.contains_key("chosen.example.com"),
                "operator-registered asset drained"
            );
            state
                .research
                .investigation
                .check_integrity()
                .expect("integrity holds after drain");
            let drained = before - MAX_RETAINED_ASSETS;
            assert_eq!(archive_counts(session)["assets"], json!(drained));
            let archive = hunt_directory(session)
                .unwrap()
                .join("assets-archive.jsonl");
            let lines = std::fs::read_to_string(archive).unwrap();
            assert_eq!(lines.lines().count(), drained);
            // Below the trigger a second pass is a no-op.
            assert!(!compact_assets(session, &mut state));
        });
    }

    #[test]
    fn credential_probe_surface_scopes_to_mutating_auth_steps() {
        assert_eq!(
            credential_probe_surface("POST", "https://API.example.test/auth/verify-otp?attempt=3")
                .as_deref(),
            Some("POST https://api.example.test/auth/verify-otp"),
            "query variation must not mint a fresh surface or budget"
        );
        // Reads and planned-matrix shapes are not convergence surfaces.
        assert!(credential_probe_surface("GET", "https://api.example.test/auth/me").is_none());
        assert!(credential_probe_surface("POST", "https://api.example.test/orders/123").is_none());
    }

    #[test]
    fn credential_wall_names_the_prerequisite_in_summary() {
        let mut wall = exchange("https://api.example.test/login", 200);
        wall.method = "POST".into();
        wall.response_body = Some(
            "{\"status\":\"otp_required\",\"message\":\"enter the verification code sent to you\"}"
                .into(),
        );
        assert_eq!(
            credential_wall_surface(&wall).as_deref(),
            Some("https://api.example.test/login")
        );
        let state = runtime_with_exchanges(vec![wall]);
        let summary = state.summary();
        assert_eq!(
            summary["credential_walls"][0]["surface"],
            "https://api.example.test/login"
        );
        assert!(
            summary["credential_walls"][0]["prerequisite"]
                .as_str()
                .is_some_and(|text| text.contains("self-provisioned fixture"))
        );
        // An ordinary rejection is not a wall.
        let mut rejection = exchange("https://api.example.test/login", 401);
        rejection.response_body = Some("invalid credentials".into());
        assert!(credential_wall_surface(&rejection).is_none());
    }

    #[test]
    fn converged_surface_parks_matching_lead_as_blocked_with_reopen() {
        use crate::alphacode_security_core::investigation::InvestigationStatus;
        let mut state = runtime_with_exchanges(Vec::new());
        let _ = state
            .research
            .investigation
            .discover("https://api.example.test/auth/verify-otp", "test");
        let id = state
            .research
            .investigation
            .propose(
                "https://api.example.test/auth/verify-otp",
                "mfa",
                "empty code is accepted",
            )
            .unwrap();
        state
            .research
            .investigation
            .plan(
                &id,
                "empty code is rejected".into(),
                vec!["submit empty code once".into()],
                None,
                Vec::new(),
            )
            .unwrap();
        state
            .research
            .investigation
            .transition(
                &id,
                InvestigationStatus::Hypothesized,
                "bounded probe set planned",
                &Default::default(),
            )
            .unwrap();
        park_converged_leads(
            &mut state,
            "POST https://api.example.test/auth/verify-otp",
            9,
        );
        let lead = &state.research.investigation.leads()[&id];
        assert_eq!(lead.status, InvestigationStatus::Blocked);
        assert!(state.parked.contains_key(&id));
        let blocker = lead.blocker.as_deref().unwrap_or_default();
        assert!(
            blocker.contains("operator-supplied fixture")
                || blocker.contains("self-provisioned fixture"),
            "{blocker}"
        );
        assert!(blocker.contains("Reopen when"), "{blocker}");
    }

    /// C-6 residual caps: proofs/controls/bundles/dns drain to
    /// append-only archives past their bounds, protected records
    /// (live-lead proof, candidate/closed controls, converged
    /// streak, takeover-candidate DNS) never drain, and drained
    /// proofs/DNS stay retrievable by key/host.
    #[test]
    fn collection_caps_archive_excess_and_keep_protected_records() {
        use crate::alphacode_security_core::control_ledger::{
            ControlOutcome, DEFAULT_NO_NEW_EVIDENCE_LIMIT,
        };
        use crate::alphacode_security_core::dns_watch::{DnsObservation, Resolution};
        with_temp_home("collection-caps", |session| {
            let mut state = runtime_with_exchanges(Vec::new());
            // A live lead's proof is protected; the rest are orphans.
            let _ = state
                .research
                .investigation
                .discover("https://example.com/api", "test");
            let lead_id = state
                .research
                .investigation
                .propose("https://example.com/api", "idor", "cross-account read")
                .unwrap();
            state
                .proofs
                .insert(lead_id.clone(), ProofObject::new(lead_id.clone()));
            for i in 0..retention_trigger(MAX_RETAINED_PROOFS) + 10 {
                let key = format!("orphan-{i:05}");
                state.proofs.insert(key.clone(), ProofObject::new(key));
            }
            assert!(compact_proofs(session, &mut state));
            assert_eq!(state.proofs.len(), MAX_RETAINED_PROOFS);
            assert!(
                state.proofs.contains_key(&lead_id),
                "live-lead proof drained"
            );
            let drained_proof = archived_proof(session, "orphan-00000")
                .unwrap()
                .expect("drained proof retrievable from archive");
            assert_eq!(drained_proof.finding_id, "orphan-00000");
            assert!(archived_proof(session, &lead_id).unwrap().is_none());

            // Controls: invalid bulk drains oldest-first; candidate,
            // control_works closure, and probe-convergence records stay.
            state.controls.classify(
                "POST /api/transfer",
                "authz",
                ControlOutcome::ControlBypassed,
                "cross-account transfer accepted",
            );
            state.controls.classify(
                "POST /api/login",
                "rate_limit",
                ControlOutcome::ControlWorks,
                "429 after 5 attempts",
            );
            // The first attempt is evidence; the surface converges once
            // DEFAULT_NO_NEW_EVIDENCE_LIMIT consecutive repeats follow it.
            for _ in 0..DEFAULT_NO_NEW_EVIDENCE_LIMIT + 1 {
                state
                    .controls
                    .record_probe_attempt("POST https://example.com/verify", "same");
            }
            assert!(
                state
                    .controls
                    .probe_streak("POST https://example.com/verify")
                    .is_some_and(|streak| streak.converged)
            );
            for i in 0..retention_trigger(MAX_RETAINED_CONTROL_RECORDS) + 10 {
                state.controls.classify(
                    format!("GET /bulk/{i:05}"),
                    "authz",
                    ControlOutcome::Invalid,
                    "harness precondition failed",
                );
            }
            assert!(compact_controls(session, &mut state, true));
            assert_eq!(state.controls.len(), MAX_RETAINED_CONTROL_RECORDS);
            assert_eq!(state.controls.candidates().len(), 1);
            assert!(
                !state
                    .controls
                    .should_continue("POST /api/login", "rate_limit"),
                "control_works closure drained and reopened the budget"
            );
            assert!(
                state
                    .controls
                    .probe_streak("POST https://example.com/verify")
                    .is_some_and(|streak| streak.converged),
                "converged streak drained"
            );

            // Non-converged streaks drain lowest-first past their cap.
            for i in 0..retention_trigger(MAX_RETAINED_PROBE_STREAKS) + 10 {
                state
                    .controls
                    .record_probe_attempt(&format!("POST https://h{i:05}.example/verify"), "fp");
            }
            assert!(compact_controls(session, &mut state, true));
            assert!(
                state
                    .controls
                    .probe_streak("POST https://example.com/verify")
                    .is_some_and(|streak| streak.converged),
                "converged streak drained by streak compaction"
            );

            // Bundles: per-set cap, lexicographic tail archived.
            for i in 0..retention_trigger(MAX_RETAINED_BUNDLE_ENDPOINTS) + 10 {
                state.bundles.endpoints.insert(format!("/api/{i:05}"));
            }
            assert!(compact_bundles(session, &mut state));
            assert_eq!(state.bundles.endpoints.len(), MAX_RETAINED_BUNDLE_ENDPOINTS);
            assert!(state.bundles.endpoints.contains("/api/00000"));

            // DNS: oldest bulk drains; the takeover candidate stays
            // and a drained row is retrievable by host.
            state.dns.push(DnsObservation {
                host: "dangling.example".into(),
                cname: Some("gone.provider.example".into()),
                cname_resolution: Resolution::NxDomain,
                edge_status: None,
            });
            for i in 0..retention_trigger(MAX_RETAINED_DNS_OBSERVATIONS) + 10 {
                state.dns.push(DnsObservation {
                    host: format!("h{i:05}.example"),
                    cname: None,
                    cname_resolution: Resolution::Addresses(vec!["192.0.2.1".parse().unwrap()]),
                    edge_status: None,
                });
            }
            assert!(compact_dns(session, &mut state));
            assert_eq!(state.dns.len(), MAX_RETAINED_DNS_OBSERVATIONS);
            assert!(
                state.dns.iter().any(|row| row.host == "dangling.example"),
                "takeover-candidate DNS row drained"
            );
            assert_eq!(
                crate::alphacode_security_core::dns_watch::candidates(&state.dns).len(),
                1
            );
            let drained_dns = archived_dns_observation(session, "h00000.example")
                .unwrap()
                .expect("drained DNS row retrievable from archive");
            assert_eq!(drained_dns.host, "h00000.example");

            // Count markers + summary visibility: archived, not dropped.
            let counts = archive_counts(session);
            for collection in ["proofs", "controls", "bundles", "dns"] {
                assert!(
                    counts[collection].as_u64().is_some_and(|n| n > 0),
                    "missing archive count for {collection}: {counts}"
                );
            }
            let mut summary_state = state;
            summary_state.research.session_id = session.to_string();
            let summary = summary_state.summary();
            assert_eq!(summary["archived_collections"], counts);
            assert_eq!(
                summary["retained_collections"]["proofs"],
                MAX_RETAINED_PROOFS
            );
            // Integrity + ledger render survive compaction.
            summary_state
                .research
                .investigation
                .check_integrity()
                .unwrap();
            assert!(!summary_state.research.render_findings_ledger().is_empty());
        });
    }

    /// Below the hysteresis trigger nothing drains, and a second
    /// compaction right after a drain is a no-op (no duplicate
    /// archive lines for the same records).
    #[test]
    fn collection_caps_are_noop_below_trigger_and_after_drain() {
        with_temp_home("collection-caps-noop", |session| {
            let mut state = runtime_with_exchanges(Vec::new());
            for i in 0..MAX_RETAINED_PROOFS + 10 {
                let key = format!("orphan-{i:05}");
                state.proofs.insert(key.clone(), ProofObject::new(key));
            }
            assert!(!compact_proofs(session, &mut state));
            assert_eq!(state.proofs.len(), MAX_RETAINED_PROOFS + 10);
            for i in MAX_RETAINED_PROOFS + 10..retention_trigger(MAX_RETAINED_PROOFS) + 10 {
                let key = format!("orphan-{i:05}");
                state.proofs.insert(key.clone(), ProofObject::new(key));
            }
            assert!(compact_proofs(session, &mut state));
            let counts_after_drain = archive_counts(session);
            assert!(!compact_proofs(session, &mut state));
            assert_eq!(archive_counts(session), counts_after_drain);
        });
    }

    /// A rename-replaced file with the same length and the mtime
    /// restored must still stamp differently: identity, not the
    /// clock, is what separates the two writes. This is the exact
    /// Windows same-tick shape that used to stamp-match.
    #[test]
    fn file_stamp_distinguishes_same_length_same_mtime_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("checkpoint.json");
        std::fs::write(&target, b"{\"tool_calls\":7}").unwrap();
        let before = file_stamp(&target).unwrap();
        let mtime = std::fs::metadata(&target).unwrap().modified().unwrap();

        // Staged publish, like the checkpoint writer: fresh temp
        // file renamed over the target, old file kept as `.bak`.
        let staged = dir.path().join("checkpoint.json.tmp");
        std::fs::write(&staged, b"{\"tool_calls\":9}").unwrap();
        std::fs::hard_link(&target, dir.path().join("checkpoint.bak")).unwrap();
        std::fs::rename(&staged, &target).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&target)
            .unwrap()
            .set_modified(mtime)
            .unwrap();

        let after = file_stamp(&target).unwrap();
        assert_eq!(before.len, after.len);
        assert_eq!(before.modified_nanos, after.modified_nanos);
        assert_ne!(before, after, "file identity must separate the writes");
        assert_eq!(file_stamp(&target).unwrap(), after, "stamp is stable");
    }

    /// Cache equivalence: committed transactions are served from
    /// memory, but a checkpoint rewritten behind the cache's back
    /// (another process) invalidates the entry by stamp and the
    /// next read/update builds on the foreign state.
    #[test]
    fn cache_invalidates_on_external_checkpoint_rewrite() {
        with_temp_home("cache-external-rewrite", |session| {
            ensure_started(session, "cache test").unwrap();
            update(session, |state| {
                state.ledger.tool_calls = 7;
                Ok(())
            })
            .unwrap();
            assert_eq!(read(session).unwrap().unwrap().ledger.tool_calls, 7);

            // Foreign writer: same staged-rename publish, no cache.
            // The edit is same-length (7 -> 9) and the mtime is then
            // restored to the cached file's, reproducing the Windows
            // same-tick rewrite deterministically: length+mtime alone
            // stamp-match the stale entry, so only the file identity
            // (inode / volume+file-index) can invalidate it.
            let checkpoint = path(session).unwrap();
            let cached_mtime = std::fs::metadata(&checkpoint).unwrap().modified().unwrap();
            let mut foreign = read_uncached(session, &checkpoint).unwrap();
            foreign.ledger.tool_calls = 9;
            crate::storage::write_json_fast(&checkpoint, &foreign).unwrap();
            std::fs::OpenOptions::new()
                .write(true)
                .open(&checkpoint)
                .unwrap()
                .set_modified(cached_mtime)
                .unwrap();

            assert_eq!(
                read(session).unwrap().unwrap().ledger.tool_calls,
                9,
                "stamp mismatch must evict the cached state"
            );
            update(session, |state| {
                state.ledger.tool_calls += 1;
                Ok(())
            })
            .unwrap();
            assert_eq!(read(session).unwrap().unwrap().ledger.tool_calls, 10);
        });
    }

    /// A failed transaction discards its mutations exactly as
    /// before the cache: the taken entry is not restored, so the
    /// next read re-parses the untouched disk state.
    #[test]
    fn failed_update_leaves_disk_state_authoritative() {
        with_temp_home("cache-failed-update", |session| {
            ensure_started(session, "cache test").unwrap();
            update(session, |state| {
                state.ledger.tool_calls = 5;
                Ok(())
            })
            .unwrap();
            let failed: Result<()> = update(session, |state| {
                state.ledger.tool_calls = 99;
                anyhow::bail!("simulated closure failure")
            });
            assert!(failed.is_err());
            assert_eq!(read(session).unwrap().unwrap().ledger.tool_calls, 5);
            assert_eq!(
                read_uncached(session, &path(session).unwrap())
                    .unwrap()
                    .ledger
                    .tool_calls,
                5
            );
        });
    }

    /// Deleting the checkpoint is observed despite a warm cache:
    /// reads return `None` and reserve declines, as pre-cache.
    #[test]
    fn deleted_checkpoint_reads_none_despite_warm_cache() {
        with_temp_home("cache-deleted", |session| {
            ensure_started(session, "cache test").unwrap();
            assert!(read(session).unwrap().is_some());
            std::fs::remove_file(path(session).unwrap()).unwrap();
            assert!(read(session).unwrap().is_none());
            assert!(!reserve(session, "call-1", "httpflow").unwrap());
        });
    }

    /// Crash/corruption resume: a torn primary still recovers
    /// from `.bak` through the cache path, the recovered state is
    /// what later transactions build on, and an unfinished
    /// (indeterminate) receipt survives the round trip.
    #[test]
    fn corrupt_primary_recovers_from_backup_through_cache() {
        with_temp_home("cache-corrupt-primary", |session| {
            ensure_started(session, "cache test").unwrap();
            reserve(session, "call-1", "httpflow").unwrap();
            update(session, |state| {
                state.ledger.tool_calls = 41;
                Ok(())
            })
            .unwrap();
            // `.bak` holds the pre-update state (tool_calls from the reserve);
            // corrupt the primary in place.
            let checkpoint = path(session).unwrap();
            let calls_before = read_uncached(session, &checkpoint)
                .unwrap()
                .ledger
                .tool_calls;
            assert_eq!(calls_before, 41);
            // Ensure a backup exists for recovery (write path may not always
            // leave one in this test's config).
            let bak = crate::alphacode_storage::backup_path(&checkpoint);
            if !bak.exists() {
                let mut backup_state = read_uncached(session, &checkpoint).unwrap();
                backup_state.ledger.tool_calls = 0;
                crate::storage::write_json_fast_secret(&bak, &backup_state).unwrap();
            }
            std::fs::write(&checkpoint, b"{torn").unwrap();

            let recovered = read(session).unwrap().unwrap();
            assert_ne!(
                recovered.ledger.tool_calls, 41,
                "recovery must come from the backup, not the cache"
            );
            assert!(
                recovered
                    .calls
                    .get("call-1")
                    .is_some_and(|receipt| !receipt.finished),
                "indeterminate receipt must survive recovery"
            );
            // Second read (cache-served recovered state) agrees,
            // and a transaction builds on the recovered state.
            assert_eq!(
                read(session).unwrap().unwrap().ledger.tool_calls,
                recovered.ledger.tool_calls
            );
            observe(session, "call-1", "httpflow", &json!({}), "ok", false, 3).unwrap();
            assert!(
                read(session)
                    .unwrap()
                    .unwrap()
                    .calls
                    .get("call-1")
                    .is_some_and(|receipt| receipt.finished)
            );
        });
    }

    #[test]
    fn clear_session_registries_drops_binding_flag_and_retained_secrets() {
        let session = format!("clear-registries-test-{}", std::process::id());
        let dir = tempfile::tempdir().unwrap();
        register_working_dir(&session, dir.path());
        register_secret_value(&session, "retained-secret-value-0123456789");
        if let Ok(mut sessions) = LEDGER_ONLY_SESSIONS.lock() {
            sessions.insert(&session, ());
        }
        assert_eq!(working_dir_for(&session).as_deref(), Some(dir.path()));
        assert!(is_ledger_only(&session));
        let mut state = runtime_with_exchanges(Vec::new());
        state.research.session_id = session.clone();
        assert!(
            exact_secret_values(&state)
                .iter()
                .any(|value| value == "retained-secret-value-0123456789"),
            "registered secret is retained before clear"
        );
        clear_session_registries(&session);
        assert_eq!(working_dir_for(&session), None);
        assert!(!is_ledger_only(&session));
        assert!(
            !exact_secret_values(&state)
                .iter()
                .any(|value| value == "retained-secret-value-0123456789"),
            "retained secret must not survive session close"
        );
    }

    #[test]
    fn mirror_fold_reuses_until_evidence_or_registered_secrets_change() {
        let session = format!("fold-cache-test-{}", std::process::id());
        let mut recorded = exchange("https://example.com/a", 200);
        recorded.response_body = Some("FLAG{aaaaaaaaaa}".to_string());
        let mut state = runtime_with_exchanges(vec![recorded]);
        state.research.session_id = session.clone();
        let mut fold = CachedMirrorFold::new();
        let (corpus_first, secrets_first) = fold.fingerprints(&state, None);
        assert_eq!(corpus_first, corpus_fingerprint(&state));
        let generation = fold.generation;
        // Unchanged evidence: same fingerprints, no generation bump.
        let (corpus_again, secrets_again) = fold.fingerprints(&state, None);
        assert_eq!(corpus_again, corpus_first);
        assert_eq!(secrets_again, secrets_first);
        assert_eq!(fold.generation, generation);
        // Evidence append: shape change bumps generation, refolds.
        let mut capture = exchange("https://example.com/b", 200);
        capture.response_body = Some("FLAG{bbbbbbbbbb}".to_string());
        state.exchanges.push(capture);
        let (corpus_grown, _) = fold.fingerprints(&state, None);
        assert_ne!(corpus_grown, corpus_first);
        assert_eq!(corpus_grown, corpus_fingerprint(&state));
        assert_eq!(fold.generation, generation + 1);
        // Registered secret: only the secret half moves.
        register_secret_value(&session, "fold-secret-value-0123456789");
        let (corpus_same, secrets_changed) = fold.fingerprints(&state, None);
        assert_eq!(corpus_same, corpus_grown);
        assert_ne!(secrets_changed, secrets_first);
        // Opaque invalidation drops both halves and bumps again.
        fold.invalidate();
        assert!(fold.corpus.is_none());
        assert!(fold.secrets_fingerprint.is_none());
        assert_eq!(fold.generation, generation + 2);
        let (corpus_refolded, _) = fold.fingerprints(&state, None);
        assert_eq!(corpus_refolded, corpus_grown);
        clear_session_registries(&session);
    }

    /// Two sessions' transactions overlap in time (the old global
    /// lock serialized them); the same session's never do.
    #[test]
    fn transactions_parallel_across_sessions_and_serial_within_one() {
        with_temp_home("stripes", |base| {
            // Pick two session ids on different stripes.
            let first = format!("{base}-a");
            let second = (0..10_000)
                .map(|i| format!("{base}-b{i}"))
                .find(|candidate| {
                    !std::ptr::eq(transaction_lock(candidate), transaction_lock(&first))
                })
                .expect("a different-stripe session exists");
            ensure_started(&first, "stripe test").unwrap();
            ensure_started(&second, "stripe test").unwrap();

            let (entered_tx, entered_rx) = std::sync::mpsc::channel::<String>();
            let mut releases = Vec::new();
            let mut handles = Vec::new();
            for session in [first.clone(), second.clone()] {
                let entered = entered_tx.clone();
                let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
                releases.push(release_tx);
                handles.push(std::thread::spawn(move || {
                    update(&session, |_state| {
                        entered.send(session.clone()).unwrap();
                        // Bounded wait: a serialization regression
                        // fails the assertion below instead of
                        // hanging the suite forever.
                        let _ = release_rx.recv_timeout(std::time::Duration::from_secs(10));
                        Ok(())
                    })
                    .unwrap();
                }));
            }
            drop(entered_tx);
            let mut entered = Vec::new();
            for _ in 0..2 {
                entered.push(
                    entered_rx
                        .recv_timeout(std::time::Duration::from_secs(5))
                        .expect("both sessions' transactions must be in flight together"),
                );
            }
            assert!(entered.contains(&first) && entered.contains(&second));
            for release in releases {
                let _ = release.send(());
            }
            for handle in handles {
                handle.join().unwrap();
            }

            // Same session: the second transaction cannot enter
            // while the first holds the stripe.
            let (entered_tx, entered_rx) = std::sync::mpsc::channel::<&'static str>();
            let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
            let first_clone = first.clone();
            let entered_first = entered_tx.clone();
            let holder = std::thread::spawn(move || {
                update(&first_clone, |_state| {
                    entered_first.send("first").unwrap();
                    let _ = release_rx.recv_timeout(std::time::Duration::from_secs(10));
                    Ok(())
                })
                .unwrap();
            });
            assert_eq!(
                entered_rx
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap(),
                "first"
            );
            let first_clone = first.clone();
            let waiter = std::thread::spawn(move || {
                update(&first_clone, |_state| {
                    entered_tx.send("second").unwrap();
                    Ok(())
                })
                .unwrap();
            });
            assert!(
                entered_rx
                    .recv_timeout(std::time::Duration::from_millis(300))
                    .is_err(),
                "same-session transaction entered while the stripe was held"
            );
            release_tx.send(()).unwrap();
            holder.join().unwrap();
            waiter.join().unwrap();
            assert_eq!(
                entered_rx
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap(),
                "second"
            );
            clear_session_registries(&first);
            clear_session_registries(&second);
        });
    }
}

#[cfg(test)]
mod heartbeat_tests {
    use super::*;

    fn registry() -> BTreeMap<String, HeartbeatEntry> {
        BTreeMap::new()
    }

    #[test]
    fn claim_starts_once_and_refreshes_activity() {
        let mut sessions = registry();
        let t0 = std::time::Instant::now();
        assert_eq!(
            heartbeat_claim_in(&mut sessions, "s1", t0, 256, 7),
            HeartbeatClaim::Start { generation: 7 }
        );
        let t1 = t0 + std::time::Duration::from_secs(3600);
        assert_eq!(
            heartbeat_claim_in(&mut sessions, "s1", t1, 256, 8),
            HeartbeatClaim::AlreadyRunning
        );
        // The refresh moved last_activity, so the original thread is
        // not stale at t1 even with a short stale bound.
        assert!(heartbeat_continue_in(
            &mut sessions,
            "s1",
            7,
            t1,
            std::time::Duration::from_secs(60)
        ));
    }

    #[test]
    fn claim_at_cap_is_refused_not_silently_dropped() {
        let mut sessions = registry();
        let t0 = std::time::Instant::now();
        assert_eq!(
            heartbeat_claim_in(&mut sessions, "s1", t0, 1, 1),
            HeartbeatClaim::Start { generation: 1 }
        );
        assert_eq!(
            heartbeat_claim_in(&mut sessions, "s2", t0, 1, 2),
            HeartbeatClaim::AtCap
        );
        assert!(!sessions.contains_key("s2"));
        // An already-registered session still refreshes at cap.
        assert_eq!(
            heartbeat_claim_in(&mut sessions, "s1", t0, 1, 3),
            HeartbeatClaim::AlreadyRunning
        );
    }

    #[test]
    fn stale_session_thread_exits_and_frees_its_slot() {
        let mut sessions = registry();
        let t0 = std::time::Instant::now();
        heartbeat_claim_in(&mut sessions, "s1", t0, 256, 7);
        let later = t0 + HEARTBEAT_STALE_AFTER + std::time::Duration::from_secs(1);
        assert!(!heartbeat_continue_in(
            &mut sessions,
            "s1",
            7,
            later,
            HEARTBEAT_STALE_AFTER
        ));
        assert!(sessions.is_empty(), "stale entry must be removed");
        // A resumed session can claim a fresh thread afterwards —
        // the spawn-failure rollback path relies on the same
        // remove-then-retry shape.
        assert_eq!(
            heartbeat_claim_in(&mut sessions, "s1", later, 256, 8),
            HeartbeatClaim::Start { generation: 8 }
        );
    }

    #[test]
    fn released_or_superseded_thread_exits_without_touching_the_new_entry() {
        let mut sessions = registry();
        let t0 = std::time::Instant::now();
        heartbeat_claim_in(&mut sessions, "s1", t0, 256, 7);
        // Released (termination flush): thread exits.
        sessions.remove("s1");
        assert!(!heartbeat_continue_in(
            &mut sessions,
            "s1",
            7,
            t0,
            HEARTBEAT_STALE_AFTER
        ));
        // Re-claimed by a newer generation (resume): the old thread
        // exits and must not remove the new entry.
        heartbeat_claim_in(&mut sessions, "s1", t0, 256, 9);
        assert!(!heartbeat_continue_in(
            &mut sessions,
            "s1",
            7,
            t0,
            HEARTBEAT_STALE_AFTER
        ));
        assert_eq!(sessions["s1"].generation, 9);
        assert!(heartbeat_continue_in(
            &mut sessions,
            "s1",
            9,
            t0,
            HEARTBEAT_STALE_AFTER
        ));
    }

    #[test]
    fn engagement_active_excludes_ledger_only_and_unknown_sessions() {
        // Unique ids: these registries are process-global.
        let suffix = format!("{}-heartbeat-tests", std::process::id());
        let unknown = format!("unknown-{suffix}");
        assert!(!engagement_active(&unknown));

        let ledger_only = format!("ledger-only-{suffix}");
        if let Ok(mut sessions) = LEDGER_ONLY_SESSIONS.lock() {
            sessions.insert(&ledger_only, ());
        }
        if let Ok(mut sessions) = HEARTBEAT_SESSIONS.lock() {
            sessions.insert(
                ledger_only.clone(),
                HeartbeatEntry {
                    generation: u64::MAX,
                    last_activity: std::time::Instant::now(),
                },
            );
        }
        assert!(
            !engagement_active(&ledger_only),
            "ledger-only (CTF) sessions must not arm hunt hardening"
        );
        heartbeat_release(&ledger_only);
        if let Ok(mut sessions) = LEDGER_ONLY_SESSIONS.lock() {
            sessions.remove(&ledger_only);
        }

        let active = format!("active-{suffix}");
        if let Ok(mut sessions) = HEARTBEAT_SESSIONS.lock() {
            sessions.insert(
                active.clone(),
                HeartbeatEntry {
                    generation: u64::MAX - 1,
                    last_activity: std::time::Instant::now(),
                },
            );
        }
        assert!(engagement_active(&active));
        heartbeat_release(&active);
        assert!(!heartbeat_registered(&active));
    }

    #[test]
    fn transaction_stripes_serialize_same_session_and_parallelize_others() {
        let session = format!("stripe-test-{}", std::process::id());
        assert!(std::ptr::eq(
            transaction_lock(&session),
            transaction_lock(&session)
        ));
        // Find a session on a different stripe.
        let other = (0..10_000)
            .map(|i| format!("{session}-other-{i}"))
            .find(|candidate| {
                !std::ptr::eq(transaction_lock(candidate), transaction_lock(&session))
            })
            .expect("a different-stripe session exists");
        let _held = transaction_lock(&session).lock().unwrap();
        assert!(
            transaction_lock(&session).try_lock().is_err(),
            "same session must stay serial"
        );
        assert!(
            transaction_lock(&other).try_lock().is_ok(),
            "different-stripe session must not queue behind this one"
        );
    }

    #[test]
    fn session_registry_caps_with_oldest_first_eviction_and_recency_refresh() {
        let mut registry: SessionRegistry<usize> = SessionRegistry::new();
        for i in 0..MAX_SESSION_REGISTRY_ENTRIES {
            assert_eq!(registry.insert(&format!("s{i}"), i), None);
        }
        // Refresh s0: s1 becomes the oldest and is evicted next.
        assert_eq!(registry.insert("s0", 0), None);
        assert_eq!(
            registry.insert("overflow", 1),
            Some("s1".to_string()),
            "cap evicts the oldest-registered entry"
        );
        assert!(registry.contains("s0"));
        assert!(!registry.contains("s1"));
        assert_eq!(registry.entries.len(), MAX_SESSION_REGISTRY_ENTRIES);
        assert_eq!(registry.remove("overflow"), Some(1));
        assert!(!registry.contains("overflow"));
    }
}
