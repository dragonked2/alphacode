//! Durable safeguards and health snapshots for long-running agent sessions.
//!
//! The guard counts provider usage as responses arrive (so compaction cannot
//! reduce the budget), persists verified facts and blockers beside the
//! session, and provides a small process-local view for the TUI.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const DEFAULT_MAX_TOKENS: u64 = 8_000_000;
const DEFAULT_MAX_SECONDS: u64 = 7_200;
const DEFAULT_IDENTICAL_FAILURES: u32 = 3;
const MAX_FACTS: usize = 32;
const MAX_PENDING: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetLimits {
    pub max_tokens: u64,
    pub max_seconds: u64,
    pub identical_failures: u32,
    pub long_run_seconds: u64,
    pub long_run_turns: u64,
    pub wake_seconds: u64,
    pub escalate_seconds: u64,
    pub allow_weak_long_run: bool,
}

impl Default for BudgetLimits {
    fn default() -> Self {
        Self::from_env()
    }
}

impl BudgetLimits {
    pub fn from_env() -> Self {
        fn number(name: &str, fallback: u64) -> u64 {
            std::env::var(name)
                .ok()
                .and_then(|value| value.trim().parse().ok())
                .filter(|value| *value > 0)
                .unwrap_or(fallback)
        }
        let allow_weak_long_run =
            std::env::var("ALPHACODE_ALLOW_FREE_LONG_RUN").is_ok_and(|value| {
                matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes"
                )
            });
        Self {
            max_tokens: number("ALPHACODE_MAX_SESSION_TOKENS", DEFAULT_MAX_TOKENS),
            max_seconds: number("ALPHACODE_MAX_SESSION_SECONDS", DEFAULT_MAX_SECONDS),
            identical_failures: number(
                "ALPHACODE_MAX_IDENTICAL_FAILURES",
                DEFAULT_IDENTICAL_FAILURES as u64,
            )
            .min(u32::MAX as u64) as u32,
            long_run_seconds: number("ALPHACODE_FREE_LONG_RUN_SECONDS", 3_600),
            long_run_turns: number("ALPHACODE_FREE_LONG_RUN_TURNS", 100),
            wake_seconds: number("ALPHACODE_GUARD_WAKE_SECONDS", 600),
            escalate_seconds: number("ALPHACODE_GUARD_ESCALATE_SECONDS", 1_800),
            allow_weak_long_run,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct VerifiedFact {
    pub fact: String,
    pub evidence: String,
    pub method: String,
    pub at_unix_secs: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct GuardBlocker {
    pub key: String,
    pub tool: String,
    pub input_digest: String,
    pub summary: String,
    pub reopen_condition: String,
    pub failures: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct FailureRecord {
    key: String,
    tool: String,
    summary: String,
    count: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
struct GuardLedger {
    objective: String,
    cumulative_tokens: u64,
    turns: u64,
    compactions: u64,
    verified_facts: Vec<VerifiedFact>,
    blockers: Vec<GuardBlocker>,
    pending_claims: Vec<String>,
    failures: Vec<FailureRecord>,
    stalled_reason: Option<String>,
    #[serde(default)]
    active_elapsed_secs: u64,
    #[serde(default)]
    last_progress_unix_secs: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuardSnapshot {
    pub cumulative_tokens: u64,
    pub token_budget: u64,
    pub turns: u64,
    pub last_verified_fact: Option<String>,
    pub blockers: usize,
    pub unverified_claims: usize,
    pub stalled_reason: Option<String>,
    pub active_elapsed_secs: u64,
    pub last_progress_unix_secs: u64,
    pub turn_active: bool,
}

#[derive(Debug)]
pub struct SessionGuard {
    session_id: String,
    objective: String,
    path: PathBuf,
    limits: BudgetLimits,
    ledger: GuardLedger,
    started: Instant,
    turn_open: bool,
    last_progress: Instant,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuardHalt {
    Budget(String),
    WeakRoute(String),
}

impl std::fmt::Display for GuardHalt {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Budget(message) | Self::WeakRoute(message) => formatter.write_str(message),
        }
    }
}

impl SessionGuard {
    fn guard_dir() -> PathBuf {
        crate::storage::alphacode_dir()
            .unwrap_or_else(|_| PathBuf::from(std::env::temp_dir()).join("alphacode"))
            .join("session-guards")
    }

    fn guard_path(session_id: &str) -> PathBuf {
        Self::guard_dir().join(format!("{session_id}.json"))
    }

    fn stall_report_path(session_id: &str) -> PathBuf {
        Self::guard_dir().join(format!("{session_id}.stall.md"))
    }

    pub fn open(session_id: &str, objective: &str, working_dir: Option<&str>) -> Self {
        let path = Self::guard_path(session_id);
        let mut ledger = crate::storage::read_json::<GuardLedger>(&path).unwrap_or_default();
        if !objective.trim().is_empty() {
            ledger.objective = objective.trim().to_string();
        }
        let _ = working_dir;
        let guard = Self {
            session_id: session_id.to_string(),
            objective: ledger.objective.clone(),
            path,
            limits: BudgetLimits::from_env(),
            ledger,
            started: Instant::now(),
            turn_open: false,
            last_progress: Instant::now(),
        };
        guard.publish();
        guard
    }

    fn persist(&self) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = crate::storage::write_json_fast(&self.path, &self.ledger);
        self.publish();
    }

    fn publish(&self) {
        if let Ok(mut registry) = registry().lock() {
            registry.insert(self.session_id.clone(), self.snapshot());
        }
    }

    pub fn snapshot(&self) -> GuardSnapshot {
        let running = if self.turn_open {
            self.started.elapsed().as_secs()
        } else {
            0
        };
        let elapsed = self.ledger.active_elapsed_secs.saturating_add(running);
        GuardSnapshot {
            cumulative_tokens: self.ledger.cumulative_tokens,
            token_budget: self.limits.max_tokens,
            turns: self.ledger.turns,
            last_verified_fact: self
                .ledger
                .verified_facts
                .last()
                .map(|fact| fact.fact.clone()),
            blockers: self.ledger.blockers.len(),
            unverified_claims: self.ledger.pending_claims.len(),
            stalled_reason: self.ledger.stalled_reason.clone(),
            active_elapsed_secs: elapsed,
            last_progress_unix_secs: self.ledger.last_progress_unix_secs,
            turn_active: active_turns()
                .lock()
                .is_ok_and(|active| active.contains(&self.session_id)),
        }
    }

    pub fn record_turn_start(&mut self) {
        if self.turn_open {
            self.end_turn();
        }
        if let Ok(mut active) = active_turns().lock() {
            active.insert(self.session_id.clone());
        }
        self.ledger.turns = self.ledger.turns.saturating_add(1);
        self.ledger.stalled_reason = None;
        self.started = Instant::now();
        self.turn_open = true;
        self.last_progress = Instant::now();
        self.ledger.last_progress_unix_secs = unix_now();
        self.persist();
    }

    pub fn set_objective(&mut self, objective: &str) {
        if !objective.trim().is_empty() && self.ledger.objective != objective.trim() {
            self.ledger.objective = objective.trim().to_string();
            self.objective = self.ledger.objective.clone();
            self.persist();
        }
    }

    pub fn set_stalled_reason(&mut self, reason: String) {
        self.ledger.stalled_reason = Some(reason);
        self.persist();
    }

    pub fn record_usage(&mut self, input: u64, output: u64, cache_read: u64, cache_write: u64) {
        self.ledger.cumulative_tokens = self
            .ledger
            .cumulative_tokens
            .saturating_add(input)
            .saturating_add(output)
            .saturating_add(cache_read)
            .saturating_add(cache_write);
        self.persist();
    }

    pub fn check_budget(&self) -> Option<GuardHalt> {
        if self.ledger.cumulative_tokens >= self.limits.max_tokens {
            return Some(GuardHalt::Budget(format!(
                "Session token budget reached ({}/{}). See STALL_REPORT.md for verified progress and the next step.",
                self.ledger.cumulative_tokens, self.limits.max_tokens
            )));
        }
        let running = if self.turn_open {
            self.started.elapsed().as_secs()
        } else {
            0
        };
        let elapsed = self.ledger.active_elapsed_secs + running;
        (elapsed >= self.limits.max_seconds).then(|| {
            GuardHalt::Budget(format!(
                "Session time budget reached ({}s/{}s). See STALL_REPORT.md for verified progress and the next step.",
                elapsed, self.limits.max_seconds
            ))
        })
    }

    pub fn check_long_run_route(&self, model: &str, route: Option<&str>) -> Option<GuardHalt> {
        if self.limits.allow_weak_long_run {
            return None;
        }
        let weak = crate::alphacode_provider_metadata::free_pool::is_free_tier_model_id(model)
            || route.is_some_and(|route| {
                let route = route.to_ascii_lowercase();
                route.contains("free") || route.contains("weak")
            })
            || ["small", "mini", "haiku", "flash", "lite"]
                .iter()
                .any(|keyword| model.to_ascii_lowercase().contains(keyword));
        let running = if self.turn_open {
            self.started.elapsed().as_secs()
        } else {
            0
        };
        let long = self.ledger.active_elapsed_secs + running >= self.limits.long_run_seconds
            || self.ledger.turns >= self.limits.long_run_turns;
        (weak && long).then(|| {
            GuardHalt::WeakRoute(
                "Long autonomous work requires a stronger route, or explicit operator opt-in through ALPHACODE_ALLOW_FREE_LONG_RUN=1.".into(),
            )
        })
    }

    pub fn refusal_for_call(&self, tool: &str, input: &serde_json::Value) -> Option<String> {
        let prefix = format!("{tool}:{}:", digest_input(input));
        self.ledger
            .blockers
            .iter()
            .find(|blocker| {
                blocker.tool == tool
                    && (blocker.key.starts_with(&prefix)
                        || blocker.key == format!("{tool}:{}:*", digest_input(input)))
            })
            .map(|blocker| {
                format!(
                    "Repeated failure is blocked: {}. Reopen only when {}.",
                    blocker.summary, blocker.reopen_condition
                )
            })
    }

    pub fn record_tool_result(
        &mut self,
        tool: &str,
        input: &serde_json::Value,
        output: &str,
        success: bool,
    ) -> Option<String> {
        if success {
            self.last_progress = Instant::now();
            self.ledger.last_progress_unix_secs = unix_now();
            let input_digest = digest_input(input);
            self.ledger.failures.retain(|failure| failure.tool != tool);
            self.ledger
                .blockers
                .retain(|blocker| !(blocker.tool == tool && blocker.input_digest == input_digest));
            self.record_tool_claims(output);
            self.persist();
            return None;
        }
        let error = normalized_error(output);
        let key = failure_key(tool, input, &error);
        let record = self
            .ledger
            .failures
            .iter_mut()
            .find(|failure| failure.key == key);
        let count = if let Some(record) = record {
            record.count = record.count.saturating_add(1);
            record.count
        } else {
            self.ledger.failures.push(FailureRecord {
                key: key.clone(),
                tool: tool.to_string(),
                summary: error.clone(),
                count: 1,
            });
            1
        };
        let mut halt = None;
        if count >= self.limits.identical_failures {
            let blocker = GuardBlocker {
                key,
                tool: tool.to_string(),
                input_digest: digest_input(input),
                summary: error,
                reopen_condition:
                    "the input, environment, or recovery method changes and is verified".into(),
                failures: count,
            };
            let refusal = format!(
                "Repeated failure blocked after {count} attempts: {}. Reopen only when {}.",
                blocker.summary, blocker.reopen_condition
            );
            if !self
                .ledger
                .blockers
                .iter()
                .any(|existing| existing.key == blocker.key)
            {
                self.ledger.blockers.push(blocker);
            }
            halt = Some(refusal);
        }
        self.persist();
        halt
    }

    pub fn record_verified_fact(&mut self, fact: &str, evidence: &str, method: &str) {
        let fact = fact.trim();
        if fact.is_empty() || evidence.trim().is_empty() || method.trim().is_empty() {
            return;
        }
        self.ledger.verified_facts.push(VerifiedFact {
            fact: fact.to_string(),
            evidence: evidence.trim().to_string(),
            method: method.trim().to_string(),
            at_unix_secs: unix_now(),
        });
        self.ledger.verified_facts.truncate(MAX_FACTS);
        self.ledger
            .pending_claims
            .retain(|claim| !claim.eq_ignore_ascii_case(fact));
        self.last_progress = Instant::now();
        self.persist();
    }

    fn record_tool_claims(&mut self, output: &str) {
        let lower = output.to_ascii_lowercase();
        let claims = [
            "no match",
            "tests passed",
            "completed successfully",
            "success: true",
        ];
        for marker in claims {
            if lower.contains(marker)
                && !self
                    .ledger
                    .pending_claims
                    .iter()
                    .any(|claim| claim == marker)
            {
                self.ledger.pending_claims.push(marker.into());
                self.ledger.pending_claims.truncate(MAX_PENDING);
            }
        }
    }

    pub fn note_compaction(&mut self) -> String {
        self.ledger.compactions = self.ledger.compactions.saturating_add(1);
        self.persist();
        format!(
            "SESSION_GUARD_PIN_MARKER objective={} last_verified_facts={:?} compactions={}",
            self.objective,
            self.ledger
                .verified_facts
                .iter()
                .rev()
                .take(3)
                .map(|fact| fact.fact.as_str())
                .collect::<Vec<_>>(),
            self.ledger.compactions
        )
    }

    pub fn add_blocker(&mut self, tool: &str, input: &serde_json::Value, summary: &str) {
        let input_digest = digest_input(input);
        let key = format!("{tool}:{input_digest}:*");
        let blocker = GuardBlocker {
            key: key.clone(),
            tool: tool.to_string(),
            input_digest,
            summary: summary.to_string(),
            reopen_condition: "the input, environment, or recovery method changes and is verified"
                .into(),
            failures: self.limits.identical_failures,
        };
        if !self
            .ledger
            .blockers
            .iter()
            .any(|existing| existing.key == key)
        {
            self.ledger.blockers.push(blocker);
        }
        self.persist();
    }

    pub fn heartbeat(&mut self) {
        self.last_progress = Instant::now();
        self.ledger.last_progress_unix_secs = unix_now();
        self.publish();
    }

    pub fn elapsed_since_progress(&self) -> Duration {
        self.last_progress.elapsed()
    }

    pub fn heartbeat_timeout(&self) -> Duration {
        Duration::from_secs(60)
    }

    pub fn persist_elapsed(&mut self) {
        if self.turn_open {
            self.ledger.active_elapsed_secs = self
                .ledger
                .active_elapsed_secs
                .saturating_add(self.started.elapsed().as_secs());
            self.started = Instant::now();
        }
        self.ledger.last_progress_unix_secs = unix_now();
        self.persist();
    }

    pub fn end_turn(&mut self) {
        if let Ok(mut active) = active_turns().lock() {
            active.remove(&self.session_id);
        }
        if self.turn_open {
            self.ledger.active_elapsed_secs = self
                .ledger
                .active_elapsed_secs
                .saturating_add(self.started.elapsed().as_secs());
            self.turn_open = false;
            self.started = Instant::now();
        }
        self.ledger.last_progress_unix_secs = unix_now();
        self.persist();
    }

    pub fn watchdog_tick_from_timestamp(&mut self, now_unix_secs: u64) -> bool {
        if self.ledger.stalled_reason.is_some() || self.ledger.last_progress_unix_secs == 0 {
            return false;
        }
        let idle = now_unix_secs.saturating_sub(self.ledger.last_progress_unix_secs);
        if idle < self.limits.escalate_seconds {
            return false;
        }
        self.ledger.stalled_reason = Some(format!(
            "No verified fact or successful tool progress for {idle} seconds."
        ));
        self.write_stall_report();
        self.persist();
        true
    }

    pub fn watchdog_tick(&mut self, active: bool) -> bool {
        if !active || self.ledger.stalled_reason.is_some() {
            return false;
        }
        let idle = self.last_progress.elapsed();
        if idle >= Duration::from_secs(self.limits.escalate_seconds) {
            self.ledger.stalled_reason = Some(format!(
                "No verified fact or successful tool progress for {} seconds.",
                idle.as_secs()
            ));
            self.write_stall_report();
            self.persist();
            return true;
        }
        false
    }

    pub fn write_stall_report(&self) {
        let report_path = Self::stall_report_path(&self.session_id);
        let facts = self
            .ledger
            .verified_facts
            .iter()
            .map(|fact| format!("- {} ({}; {})", fact.fact, fact.method, fact.evidence))
            .collect::<Vec<_>>()
            .join("\n");
        let blockers = self
            .ledger
            .blockers
            .iter()
            .map(|blocker| {
                format!(
                    "- {}: {}. Reopen when {}.",
                    blocker.tool, blocker.summary, blocker.reopen_condition
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let pending = self
            .ledger
            .pending_claims
            .iter()
            .map(|claim| format!("- {claim}"))
            .collect::<Vec<_>>()
            .join("\n");
        let body = format!(
            "# Stall report\n\n## Objective\n{}\n\n## Reason\n{}\n\n## Budget and progress\n- Tokens: {} / {}\n- Active seconds: {} / {}\n- Turns: {}\n\n## Verified facts\n{}\n\n## Blockers and reopen conditions\n{}\n\n## Unverified claims\n{}\n\n## Next executable step\nReview the latest session evidence and resume with a changed, verifiable action.\n\n## Reopen condition\nResume when the next step can be executed with a changed input or a stronger verification method.\n",
            self.objective,
            self.ledger
                .stalled_reason
                .as_deref()
                .unwrap_or("Session budget exhausted"),
            self.ledger.cumulative_tokens,
            self.limits.max_tokens,
            {
                let running = if self.turn_open {
                    self.started.elapsed().as_secs()
                } else {
                    0
                };
                self.ledger.active_elapsed_secs + running
            },
            self.limits.max_seconds,
            self.ledger.turns,
            if facts.is_empty() {
                "- None verified yet"
            } else {
                &facts
            },
            if blockers.is_empty() {
                "- None"
            } else {
                &blockers
            },
            if pending.is_empty() {
                "- None"
            } else {
                &pending
            },
        );
        let _ = std::fs::write(report_path, body);
    }
}

pub fn snapshot(session_id: &str) -> Option<GuardSnapshot> {
    registry().lock().ok()?.get(session_id).cloned()
}

pub fn publish_snapshot(session_id: &str, snapshot: GuardSnapshot) {
    if let Ok(mut entries) = registry().lock() {
        entries.insert(session_id.to_string(), snapshot);
    }
}

pub fn clear_snapshot(session_id: &str) {
    if let Ok(mut entries) = registry().lock() {
        entries.remove(session_id);
    }
}

pub struct ActiveTurnGuard(String);

impl ActiveTurnGuard {
    pub fn new(session_id: &str) -> Self {
        if let Ok(mut active) = active_turns().lock() {
            active.insert(session_id.to_string());
        }
        Self(session_id.to_string())
    }
}

impl Drop for ActiveTurnGuard {
    fn drop(&mut self) {
        if let Ok(mut active) = active_turns().lock() {
            active.remove(&self.0);
        }
    }
}

pub fn watchdog_tick_all() -> Vec<(String, String)> {
    let configured_threshold = BudgetLimits::from_env().escalate_seconds;
    let active_ids = active_turns()
        .lock()
        .map(|active| active.clone())
        .unwrap_or_default();
    let Ok(mut entries) = registry().lock() else {
        return Vec::new();
    };
    let mut escalated = Vec::new();
    for (session_id, snapshot) in entries.iter_mut() {
        let idle = unix_now().saturating_sub(snapshot.last_progress_unix_secs);
        if active_ids.contains(session_id)
            && snapshot.stalled_reason.is_none()
            && snapshot.last_progress_unix_secs > 0
            && idle >= configured_threshold
        {
            let reason =
                format!("No verified fact or successful tool progress for {idle} seconds.");
            snapshot.stalled_reason = Some(reason.clone());
            let report = format!(
                "# Stall report\n\n## Objective\n(see persistent session guard ledger)\n\n## Reason\n{reason}\n\n## Budget and progress\n- Tokens: {} / {}\n- Turns: {}\n\n## Verified facts\n{}\n\n## Blockers\n{}\n\n## Unverified claims\n{}\n\n## Next executable step\nInspect the session ledger and choose an action with a measurable result.\n\n## Reopen condition\nResume when a changed action can be verified.\n",
                snapshot.cumulative_tokens,
                snapshot.token_budget,
                snapshot.turns,
                snapshot
                    .last_verified_fact
                    .as_deref()
                    .unwrap_or("None recorded"),
                snapshot.blockers,
                snapshot.unverified_claims,
            );
            let report_path = SessionGuard::stall_report_path(session_id);
            if let Some(parent) = report_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(report_path, report);
            escalated.push((session_id.clone(), reason));
        }
    }
    escalated
}

pub fn active_snapshot_ids() -> Vec<String> {
    registry()
        .lock()
        .map(|entries| entries.keys().cloned().collect())
        .unwrap_or_default()
}

fn registry() -> &'static Mutex<HashMap<String, GuardSnapshot>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, GuardSnapshot>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn active_turns() -> &'static Mutex<std::collections::HashSet<String>> {
    static ACTIVE: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

fn normalized_error(output: &str) -> String {
    output
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("tool failed")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(400)
        .collect()
}

fn failure_key(tool: &str, input: &serde_json::Value, error: &str) -> String {
    format!("{tool}:{}:{}", digest_input(input), digest_text(error))
}

fn digest_input(input: &serde_json::Value) -> String {
    serde_json::to_string(input)
        .map(|canonical| digest_text(&canonical))
        .unwrap_or_else(|_| digest_text("invalid-json"))
}

fn digest_text(text: &str) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard() -> SessionGuard {
        let path = std::env::temp_dir().join(format!("guard-test-{}.json", unix_now()));
        SessionGuard {
            session_id: "test-session".into(),
            objective: "verify a thing".into(),
            path,
            limits: BudgetLimits {
                max_tokens: 100,
                max_seconds: 100,
                identical_failures: 3,
                long_run_seconds: 3_600,
                long_run_turns: 100,
                wake_seconds: 600,
                escalate_seconds: 1_800,
                allow_weak_long_run: false,
            },
            ledger: GuardLedger::default(),
            started: Instant::now(),
            turn_open: false,
            last_progress: Instant::now(),
        }
    }

    #[test]
    fn token_budget_is_monotonic_and_halts_at_limit() {
        let mut guard = guard();
        guard.record_usage(40, 10, 5, 0);
        guard.record_usage(35, 10, 0, 0);
        assert_eq!(guard.snapshot().cumulative_tokens, 100);
        assert!(matches!(guard.check_budget(), Some(GuardHalt::Budget(_))));
    }

    #[test]
    fn third_identical_failure_blocks_retry_and_success_records_evidence() {
        let mut guard = guard();
        let input = serde_json::json!({"path":"a"});
        assert!(
            guard
                .record_tool_result("read", &input, "Command failed: missing", false)
                .is_none()
        );
        assert!(
            guard
                .record_tool_result("read", &input, "Command failed: missing", false)
                .is_none()
        );
        assert!(
            guard
                .record_tool_result("read", &input, "Command failed: missing", false)
                .is_some()
        );
        assert!(guard.refusal_for_call("read", &input).is_some());
        guard.record_verified_fact(
            "read completed",
            "verified by checksum",
            "independent checksum comparison",
        );
        guard.record_tool_result(
            "read",
            &serde_json::json!({"path":"b"}),
            "read output",
            true,
        );
        assert_eq!(
            guard.snapshot().last_verified_fact.as_deref(),
            Some("read completed")
        );
    }

    #[test]
    fn active_turn_guard_tracks_turn_lifecycle() {
        let session_id = format!("guard-watchdog-{}", unix_now());
        assert!(!active_turns().lock().unwrap().contains(&session_id));
        {
            let _active = ActiveTurnGuard::new(&session_id);
            assert!(active_turns().lock().unwrap().contains(&session_id));
        }
        assert!(!active_turns().lock().unwrap().contains(&session_id));
    }

    #[test]
    fn unverified_success_claim_remains_pending() {
        let mut guard = guard();
        guard.record_tool_result("bash", &serde_json::json!({}), "tests passed", true);
        assert_eq!(guard.snapshot().unverified_claims, 1);
        guard.record_verified_fact("tests passed", "test runner output", "independent test run");
        assert_eq!(guard.snapshot().unverified_claims, 0);
    }

    #[test]
    fn weak_route_guard_is_generic_and_operator_opt_in_disables_it() {
        let mut guard = guard();
        guard.ledger.active_elapsed_secs = 3_600;
        guard.limits.long_run_seconds = 3_600;
        assert!(matches!(
            guard.check_long_run_route("small-model", None),
            Some(GuardHalt::WeakRoute(_))
        ));
        guard.limits.allow_weak_long_run = true;
        assert!(guard.check_long_run_route("small-model", None).is_none());
    }

    #[test]
    fn guard_paths_are_session_scoped_and_not_session_json() {
        let ledger = SessionGuard::guard_path("sess-123");
        let report = SessionGuard::stall_report_path("sess-123");
        assert!(
            ledger.ends_with("session-guards/sess-123.json")
                || ledger.ends_with("session-guards\\sess-123.json")
        );
        assert!(
            report.ends_with("session-guards/sess-123.stall.md")
                || report.ends_with("session-guards\\sess-123.stall.md")
        );
        assert_ne!(
            ledger.file_name().unwrap().to_string_lossy(),
            "sess-123.guard.json"
        );
    }

    #[test]
    fn successful_retry_clears_matching_blocker() {
        let mut guard = guard();
        let input = serde_json::json!({"path":"a"});
        guard.record_tool_result("read", &input, "Command failed: missing", false);
        guard.record_tool_result("read", &input, "Command failed: missing", false);
        guard.record_tool_result("read", &input, "Command failed: missing", false);
        assert!(guard.refusal_for_call("read", &input).is_some());
        guard.record_tool_result("read", &input, "ok", true);
        assert!(guard.refusal_for_call("read", &input).is_none());
    }

    #[test]
    fn end_turn_is_idempotent_for_elapsed_accounting() {
        let mut guard = guard();
        guard.record_turn_start();
        guard.ledger.active_elapsed_secs = 5;
        guard.started = Instant::now() - Duration::from_secs(2);
        guard.turn_open = true;
        guard.end_turn();
        let once = guard.ledger.active_elapsed_secs;
        guard.end_turn();
        assert_eq!(guard.ledger.active_elapsed_secs, once);
        assert!(once >= 7);
    }
}
