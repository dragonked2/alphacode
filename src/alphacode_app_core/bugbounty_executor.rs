//! Concrete execution of the bug-bounty task graph through first-party tools.
//!
//! [`BugBountyOrchestrator::execute_phase_tasks`] accepts an executor closure,
//! and until now the only "executor" wired into the CLI was a placeholder that
//! marked every task completed without running anything. This module is the
//! real one: it hydrates each task's parameters from the orchestrator's
//! accumulated state (subdomains, live hosts, discovered URLs), drives the
//! actual binaries via [`crate::alphacode_app_core::tool::bounty_bridge`],
//! persists raw output files, and feeds results back through `complete_task`
//! so the orchestrator's accumulators stay the single source of truth.
//!
//! Hydration is data-driven — a task's `params` are a *template* (they contain
//! empty target lists) and this module fills them from prior phases' results.
//! Every translation is explicit below so that a tool with a different
//! contract (dnsx wants `targets`, katana wants exactly one `url`, ffuf needs
//! a `wordlist` file) gets exactly what its schema says it needs.
//!
//! Durability: state is saved to `state.json` after every phase and restored
//! on `--resume`, so a crash mid-run continues where it stopped instead of
//! re-paying for the recon phases.

use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use crate::alphacode_app_core::bugbounty_error::BountyError;
use crate::alphacode_app_core::bugbounty_metrics::{MetricsInputs, compute_metrics};
use crate::alphacode_app_core::bugbounty_orchestrator::{
    BountyPhase, BountyTask, BugBountyOrchestrator, StopReason, TaskCoverage,
    is_agent_directed_task_tool,
};
use crate::alphacode_app_core::bugbounty_program::{BountyProgram, ScopeDecisionLog};
use crate::alphacode_app_core::bugbounty_summary::ToolRunSummary;
use crate::alphacode_app_core::bugbounty_tool_compat::{
    ClassifiedFailure, ExecutionErrorCode, FailedSignatureLedger, ProbeCache,
    classify_bounty_error, validate_invocation,
};
use crate::alphacode_app_core::tool::bounty_bridge::run_task_tool;
use crate::alphacode_tool_core::{ToolContext, ToolExecutionMode};

/// How many hosts the http probe fans over in one call.
const HTTPX_TARGET_CAP: usize = 150;
/// Seeds a crawl/content-discovery task fans out over. Each seed runs as a
/// separate bounded call, so this bounds a whole crawler task's worst case.
const CRAWLER_SEED_CAP: usize = 8;
/// Directory brute-force seeds (the wordlist is small, so a few more).
const DIR_SCAN_SEED_CAP: usize = 10;
/// URLs with parameters are what sqlmap should target; level-2/risk-2 calls
/// are expensive, so stay low.
const SQLMAP_URL_CAP: usize = 4;
/// dalfox per-seed calls are cheap and bounded; a dozen covers the tail.
const XSS_SEED_CAP: usize = 12;
/// nuclei accepts a target list, so one call can carry a wide sweep.
const NUCLEI_TARGET_CAP: usize = 120;
/// corsy / crlfuzz read URL lists directly.
const MISC_URL_CAP: usize = 60;
/// nikto per-host runtime (~minutes per host) is the largest of the lot.
const NIKTO_HOST_CAP: usize = 8;
/// gospider seeds.
const GOPIDER_SEED_CAP: usize = 12;
/// ffuf endpoints per call.
const FFUF_ENDPOINT_CAP: usize = 10;
/// Auth-matrix probing targets.
const MATRIX_TARGET_CAP: usize = 25;

/// Tools whose output is one URL per line in the standard layout.
///
/// For these, the text handed to `complete_task` (and therefore the
/// orchestrator's URL accumulators) is the cleaned URL token per line rather
/// than the raw decorated stdout — otherwise httpx metadata like
/// `[200] [Title]` would pollute every downstream seed list.
const URL_LINE_TOOLS: &[&str] = &[
    "httpx",
    "httprobe",
    "katana",
    "gau",
    "waybackurls",
    "gospider",
    "hakrawler",
    "ffuf",
];

// --- embedded micro-wordlists -----------------------------------------------
//
// ffuf ships no wordlist of its own, and gobuster/feroxbuster default to a
// Linux path that does not exist on Windows. To make the brute-force tasks
// actually run anywhere, the executor materialises these into the output dir
// once per run. They are deliberately small: ~100 requests per seed keeps the
// whole task inside its `estimated_duration` envelope on a normal target.

pub const PATH_WORDLIST: &[&str] = &[
    "admin",
    "administrator",
    "api",
    "api/v1",
    "api/v2",
    "app",
    "apps",
    "assets",
    "auth",
    "backup",
    "backups",
    "blog",
    "cgi-bin",
    "config",
    "console",
    "dashboard",
    "db",
    "debug",
    "dev",
    "docs",
    "download",
    "downloads",
    "editor",
    ".env",
    ".env.bak",
    ".git/config",
    ".git/HEAD",
    "graph",
    "graphql",
    "health",
    "help",
    "home",
    "images",
    "img",
    "install",
    "internal",
    ".DS_Store",
    "js",
    "legacy",
    "login",
    "logout",
    "log",
    "logs",
    "main",
    "manage",
    "manager",
    "media",
    "member",
    "members",
    "metrics",
    ".htaccess",
    "new",
    "old",
    "panel",
    "phpinfo.php",
    "portal",
    "private",
    "profile",
    "public",
    "register",
    "release",
    "report",
    "reports",
    "repository",
    "reset",
    "resources",
    "restore",
    "robots.txt",
    "search",
    "secret",
    "secrets",
    "secure",
    "server-status",
    "service",
    "services",
    "settings",
    "setup",
    "signin",
    "signup",
    "site",
    "sitemap.xml",
    "sources",
    "sql",
    "src",
    "static",
    "status",
    "storage",
    "staging",
    "swagger",
    "swagger.json",
    "swagger/ui",
    "sys",
    "system",
    "temp",
    "template",
    "templates",
    "test",
    "tests",
    "theme",
    "themes",
    "tmp",
    "token",
    "tools",
    "upload",
    "uploads",
    "user",
    "users",
    "v1",
    "v2",
    "vendor",
    "version",
    "wp-admin",
    "wp-config.php",
    "wp-content",
    "wp-login.php",
    "xmlrpc.php",
];

/// Parameter names for the ffuf parameter-discovery task.
pub const PARAM_WORDLIST: &[&str] = &[
    "id", "user", "username", "name", "q", "s", "search", "query", "page", "p", "cat", "category",
    "type", "action", "cmd", "command", "email", "password", "pass", "token", "key", "debug",
    "test", "view", "file", "filename", "path", "dir", "lang", "redirect", "return", "url", "next",
    "callback", "ref", "continue", "domain", "host", "ip", "account", "admin", "role", "group",
    "sort", "order", "limit", "offset", "filter", "status", "date", "from", "to", "start", "end",
    "time", "size", "count", "format", "output", "export", "download",
];

// --- state persistence ---------------------------------------------------------

/// What the executor writes between phases and restores on `--resume`.
///
/// This is the whole orchestrator state minus the evidence structures: the
/// verified-finding gate (`record_verified_finding`) cross-checks proofs
/// against exchanges recorded in the same process, so persisting half of that
/// relationship would silently loosen the gate. Resumed historical scanner
/// output remains unverified; completed tasks are not automatically re-run to
/// recreate proof. Fresh observations must pass the normal evidence gate.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrchestratorSnapshot {
    #[serde(default)]
    pub context_fingerprint: Option<String>,
    #[serde(default)]
    pub intelligence: crate::alphacode_security_core::investigation::InvestigationIntelligence,
    pub target: String,
    pub current_phase: BountyPhase,
    pub tasks: BTreeMap<String, BountyTask>,
    pub subdomains: BTreeSet<String>,
    pub urls: BTreeSet<String>,
    pub ports: BTreeSet<u16>,
    pub services: BTreeMap<String, String>,
    pub vulnerabilities: BTreeMap<String, String>,
    #[serde(default)]
    pub execution_coverage: Vec<TaskCoverage>,
    #[serde(default)]
    pub control_ledger: crate::alphacode_security_core::control_ledger::ControlLedger,
    #[serde(default)]
    pub gap_audit: crate::alphacode_security_core::gap_audit::GapAudit,
    #[serde(default)]
    pub hypothesis_trials:
        BTreeMap<String, crate::alphacode_security_core::hunt_strategy::HypothesisTrial>,
    #[serde(default)]
    pub program_rules: crate::alphacode_security_core::hunt_strategy::ProgramRules,
}

const STATE_FILE: &str = "state.json";

/// The scope summary a run against `target` in `dir` will operate
/// under (P-7 hunt-start confirmation): the governing program's scope
/// when a program file is present, else the target-derived policy —
/// the same choice [`WorkflowRun::load`] makes.
pub fn scope_summary_for_run(orchestrator: &BugBountyOrchestrator, dir: &Path) -> Result<String> {
    let program = BountyProgram::load_from_dir(dir)?;
    let policy = match &program {
        Some(program) => program.scope.clone(),
        None => workflow_scope(&orchestrator.target),
    };
    Ok(policy.summary())
}

fn workflow_scope(target: &str) -> crate::alphacode_security_core::ScopePolicy {
    crate::alphacode_security_core::ScopePolicy::from_lists(
        &[target.to_owned()],
        &[],
        true,
        &[],
        0,
        6,
    )
}

/// Fail-closed scope check for one hydrated candidate (URL or host).
///
/// Discovery is not authorization: tool output and accumulators can name
/// hosts the program never granted (redirect targets, third-party assets,
/// lookalike domains). Every seed list is filtered through the session
/// policy before it can become a scanner input, and anything the policy
/// does not explicitly allow is dropped.
fn scope_allows(policy: &crate::alphacode_security_core::ScopePolicy, candidate: &str) -> bool {
    matches!(
        crate::alphacode_security_core::decide(policy, candidate),
        crate::alphacode_security_core::ScopeDecision::Allowed { .. }
    )
}

fn workflow_context_fingerprint(
    policy: &crate::alphacode_security_core::ScopePolicy,
) -> Result<String> {
    use sha2::{Digest, Sha256};

    let context = serde_json::to_vec(&(env!("CARGO_PKG_VERSION"), policy))?;
    Ok(hex::encode(Sha256::digest(context)))
}

/// Atomically write `bytes` to `path` (temp file + rename) so a crash cannot
/// leave a truncated `state.json` behind.
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| {
        anyhow!(
            "failed to create temporary file in {}: {e}",
            parent.display()
        )
    })?;
    tmp.write_all(bytes)
        .map_err(|e| anyhow!("failed to write {}: {e}", path.display()))?;
    tmp.as_file()
        .sync_all()
        .map_err(|e| anyhow!("failed to sync {}: {e}", path.display()))?;
    // Persist replaces the destination without deleting the previous snapshot
    // first. Unique temporary names also avoid collisions between task writers.
    tmp.persist(path)
        .map_err(|e| anyhow!("failed to replace {}: {}", path.display(), e.error))?;
    Ok(())
}

/// Serialize the orchestrator's accumulators and task graph to `dir/state.json`.
pub async fn save_state(orchestrator: &BugBountyOrchestrator, dir: &Path) -> Result<()> {
    let policy = workflow_scope(&orchestrator.target);
    save_state_with_policy(orchestrator, dir, &policy).await
}

/// [`save_state`] with an explicit scope policy, so a run governed by a
/// loaded [`BountyProgram`] fingerprints its checkpoints against the
/// program's rules: resuming under a different program is refused, the
/// same protection the target-derived policy always had.
pub async fn save_state_with_policy(
    orchestrator: &BugBountyOrchestrator,
    dir: &Path,
    policy: &crate::alphacode_security_core::ScopePolicy,
) -> Result<()> {
    let snapshot = OrchestratorSnapshot {
        context_fingerprint: Some(workflow_context_fingerprint(policy)?),
        intelligence: orchestrator.intelligence.read().await.clone(),
        target: orchestrator.target.clone(),
        current_phase: orchestrator.get_current_phase().await,
        tasks: orchestrator
            .tasks
            .read()
            .await
            .clone()
            .into_iter()
            .collect(),
        subdomains: orchestrator
            .subdomains
            .read()
            .await
            .iter()
            .cloned()
            .collect(),
        urls: orchestrator.urls.read().await.iter().cloned().collect(),
        ports: orchestrator.ports.read().await.iter().copied().collect(),
        services: orchestrator
            .services
            .read()
            .await
            .clone()
            .into_iter()
            .collect(),
        execution_coverage: orchestrator.execution_coverage.read().await.clone(),
        control_ledger: orchestrator.control_ledger.read().await.clone(),
        gap_audit: orchestrator.gap_audit.read().await.clone(),
        hypothesis_trials: orchestrator.hypothesis_trials.read().await.clone(),
        program_rules: orchestrator.program_rules.read().await.clone(),
        vulnerabilities: orchestrator
            .vulnerabilities
            .read()
            .await
            .clone()
            .into_iter()
            .collect(),
    };
    let bytes = serde_json::to_vec_pretty(&snapshot)?;
    atomic_write(&dir.join(STATE_FILE), &bytes)
}

/// Move a corrupt state/audit file aside so it stops poisoning every
/// `--resume` with the same parse error, without destroying the
/// evidence: the bytes stay next to the original under a
/// `.corrupt-<unix_ms>` suffix (never overwriting an earlier
/// quarantine). Returns the quarantine path, or `None` when the rename
/// itself failed — the caller still errors either way; quarantine is
/// bookkeeping, not recovery, and a corrupt snapshot is never silently
/// replaced by a fresh hunt.
fn quarantine_corrupt_file(path: &Path) -> Option<std::path::PathBuf> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    let file_name = path.file_name()?.to_str()?;
    for attempt in 0..100u32 {
        let candidate = path.with_file_name(format!("{file_name}.corrupt-{stamp}-{attempt}"));
        if candidate.exists() {
            continue;
        }
        return std::fs::rename(path, &candidate).ok().map(|()| candidate);
    }
    None
}

/// Restore a snapshot written by [`save_state`].
///
/// Returns `Ok(false)` when no state file exists (fresh run) and `Ok(true)`
/// when one was loaded. A state file belonging to a different target is
/// refused rather than merged silently.
pub async fn load_state(orchestrator: &BugBountyOrchestrator, dir: &Path) -> Result<bool> {
    let policy = workflow_scope(&orchestrator.target);
    load_state_with_policy(orchestrator, dir, &policy).await
}

/// [`load_state`] with an explicit scope policy (see
/// [`save_state_with_policy`]).
pub async fn load_state_with_policy(
    orchestrator: &BugBountyOrchestrator,
    dir: &Path,
    policy: &crate::alphacode_security_core::ScopePolicy,
) -> Result<bool> {
    let path = dir.join(STATE_FILE);
    if !path.exists() {
        return Ok(false);
    }
    let bytes =
        std::fs::read(&path).map_err(|e| anyhow!("failed to read {}: {e}", path.display()))?;
    let snapshot: OrchestratorSnapshot = serde_json::from_slice(&bytes).map_err(|e| {
        // Quarantine, then fail loudly: resuming from a guessed-fresh
        // state would replay work (including one-shot probes) the
        // corrupt snapshot had already recorded as done.
        match quarantine_corrupt_file(&path) {
            Some(quarantined) => anyhow!(
                "state file {} is corrupt ({e}); quarantined to {} so it cannot poison \
                 the next --resume. Inspect it, then either restore a valid state.json \
                 or start in a fresh directory — the hunt was NOT silently restarted",
                path.display(),
                quarantined.display()
            ),
            None => anyhow!(
                "state file {} is corrupt ({e}) and could not be quarantined; \
                 move it aside manually, then restore a valid state.json or start \
                 in a fresh directory — the hunt was NOT silently restarted",
                path.display()
            ),
        }
    })?;
    if snapshot.target != orchestrator.target {
        return Err(anyhow!(
            "state file belongs to target `{}`, not `{}`",
            snapshot.target,
            orchestrator.target
        ));
    }
    if let Some(fingerprint) = &snapshot.context_fingerprint
        && fingerprint != &workflow_context_fingerprint(policy)?
    {
        return Err(anyhow!(
            "checkpoint scope or workflow version changed; preserve the old directory for review and start in a fresh directory"
        ));
    }

    snapshot
        .intelligence
        .check_integrity()
        .map_err(|err| anyhow!("invalid investigation snapshot: {err}"))?;
    *orchestrator.intelligence.write().await = snapshot.intelligence;
    *orchestrator.current_phase.write().await = snapshot.current_phase;
    *orchestrator.tasks.write().await = snapshot.tasks.into_iter().collect();
    *orchestrator.subdomains.write().await = snapshot.subdomains.into_iter().collect();
    *orchestrator.urls.write().await = snapshot.urls.into_iter().collect();
    *orchestrator.ports.write().await = snapshot.ports.into_iter().collect();
    *orchestrator.services.write().await = snapshot.services.into_iter().collect();
    *orchestrator.vulnerabilities.write().await = snapshot.vulnerabilities.into_iter().collect();
    *orchestrator.execution_coverage.write().await = snapshot.execution_coverage;
    let ledger_snapshot = snapshot.control_ledger.clone();
    *orchestrator.control_ledger.write().await = snapshot.control_ledger;
    *orchestrator.hypothesis_trials.write().await = snapshot.hypothesis_trials;
    *orchestrator.program_rules.write().await = snapshot.program_rules;
    let mut audit = snapshot.gap_audit;
    audit.plan_surface(&orchestrator.target);
    // Restores also seed the full class universe, so a resumed run's audit
    // matrix names every class rather than only the retrospective eleven.
    audit.plan_surface_classes(&orchestrator.target);
    // Reconcile control-ledger verdicts into gap audit after seeding, so a
    // verdict is never lost when seeding overwrites a missing/custom cell.
    for record in ledger_snapshot
        .invalid()
        .into_iter()
        .chain(ledger_snapshot.candidates())
        .chain(ledger_snapshot.closed())
    {
        let state = match record.outcome {
            crate::alphacode_security_core::control_ledger::ControlOutcome::ControlWorks => {
                crate::alphacode_security_core::gap_audit::CellState::TestedHolds
            }
            crate::alphacode_security_core::control_ledger::ControlOutcome::ControlBypassed
            | crate::alphacode_security_core::control_ledger::ControlOutcome::Finding => {
                crate::alphacode_security_core::gap_audit::CellState::TestedFails
            }
            crate::alphacode_security_core::control_ledger::ControlOutcome::Invalid => {
                crate::alphacode_security_core::gap_audit::CellState::Invalid
            }
            crate::alphacode_security_core::control_ledger::ControlOutcome::Observation => {
                crate::alphacode_security_core::gap_audit::CellState::Inspected
            }
        };
        if let Some(cell) = audit.get_mut(&record.surface, &record.control_class) {
            let erases_failure = cell.state
                == crate::alphacode_security_core::gap_audit::CellState::TestedFails
                && state != crate::alphacode_security_core::gap_audit::CellState::TestedFails;
            let downgrades_coverage =
                cell.state.counts_as_coverage() && !state.counts_as_coverage();
            if !erases_failure && !downgrades_coverage {
                cell.state = state;
                cell.evidence = record.reason.clone();
                if matches!(
                    state,
                    crate::alphacode_security_core::gap_audit::CellState::Invalid
                ) && cell.blocker.is_none()
                {
                    cell.blocker = Some(record.reason.clone());
                }
            }
        } else {
            let mut cell = crate::alphacode_security_core::gap_audit::AuditCell::new(
                &record.surface,
                &record.control_class,
                state,
                crate::alphacode_security_core::effort_planner::ImpactTier::Limited,
                crate::alphacode_security_core::effort_planner::StateDepth::Stateless,
                crate::alphacode_security_core::effort_planner::OracleStrength::StateReadback,
            );
            cell.evidence = record.reason.clone();
            if matches!(
                state,
                crate::alphacode_security_core::gap_audit::CellState::Invalid
            ) {
                cell.blocker = Some(record.reason.clone());
            }
            audit.insert(cell);
        }
    }
    *orchestrator.gap_audit.write().await = audit;
    Ok(true)
}

/// Per-run reliability context: the effective scope policy, the loaded
/// program (if any), and the persistent memories the reliability core
/// maintains — scope decisions, tool probes, and permanently failed
/// invocation signatures.
///
/// One instance is built per `run_workflow` call and shared by every
/// task, so a decision or a failure recorded by one wave governs all
/// later waves, and `flush` persists the memories next to `state.json`
/// at each phase boundary.
pub struct WorkflowRun {
    /// The policy every seed and target is filtered through: the
    /// program's, when a program was loaded, else the target-derived one.
    pub policy: crate::alphacode_security_core::ScopePolicy,
    /// The loaded program, when `program.json` was present.
    pub program: Option<BountyProgram>,
    decisions: std::sync::Mutex<ScopeDecisionLog>,
    probes: tokio::sync::Mutex<ProbeCache>,
    failed_signatures: std::sync::Mutex<FailedSignatureLedger>,
    task_stats: std::sync::Mutex<std::collections::HashMap<String, TaskRunStats>>,
}

/// What the executor learned about one task's execution, for the
/// structured summary: observation lines ingested and the taxonomy codes
/// of its failures.
#[derive(Debug, Default, Clone)]
pub struct TaskRunStats {
    /// Lines the task's output contributed to the orchestrator's ingest.
    pub ingested_lines: usize,
    /// Taxonomy codes of classified failures, in order.
    pub error_codes: Vec<String>,
    /// Inputs skipped because a prior permanent failure was on record.
    pub skipped_duplicates: usize,
}

impl WorkflowRun {
    /// Build the run context for a workflow in `dir`.
    ///
    /// A `program.json` in the directory governs the run when present;
    /// its absence keeps the historical target-derived behavior. Corrupt
    /// program/ledger files are errors, never silent drops: forgetting
    /// an exclusion or a permanent failure is how both get replayed.
    pub fn load(orchestrator: &BugBountyOrchestrator, dir: &Path) -> Result<Self> {
        let program = BountyProgram::load_from_dir(dir)?;
        let policy = match &program {
            Some(program) => program.scope.clone(),
            None => workflow_scope(&orchestrator.target),
        };
        let run = Self {
            policy,
            program,
            decisions: std::sync::Mutex::new(ScopeDecisionLog::load(dir)?),
            probes: tokio::sync::Mutex::new(ProbeCache::new()),
            failed_signatures: std::sync::Mutex::new(FailedSignatureLedger::load(dir)?),
            task_stats: std::sync::Mutex::new(std::collections::HashMap::new()),
        };
        // The workflow target itself gets the first recorded decision:
        // no testing happens before scope is established for it.
        run.record_decision(&orchestrator.target);
        Ok(run)
    }

    /// The effective scope summary for this run (P-7): shown at hunt
    /// start as the confirmation and kept in the status area while the
    /// hunt runs — one string, both surfaces.
    pub fn scope_summary(&self) -> String {
        self.policy.summary()
    }

    /// Evaluate a target against the effective policy and record its decision.
    pub fn record_decision(&self, target: &str) {
        let decision = crate::alphacode_security_core::decide(&self.policy, target);
        if let Ok(mut log) = self.decisions.lock() {
            let policy_name = self
                .program
                .as_ref()
                .map_or("target-derived", |program| program.name.as_str());
            log.record_for_policy(policy_name, target, &decision);
        }
    }

    /// Probe a tool once per run and share the verdict.
    pub async fn probe(
        &self,
        tool: &str,
    ) -> crate::alphacode_app_core::bugbounty_tool_compat::ToolProbe {
        self.probes.lock().await.get(tool).await
    }

    /// The recorded permanent failure for an invocation, if any.
    pub fn prior_failure(
        &self,
        tool: &str,
        input: &Value,
    ) -> Option<crate::alphacode_app_core::bugbounty_tool_compat::FailedSignature> {
        self.failed_signatures
            .lock()
            .ok()
            .and_then(|ledger| ledger.lookup(tool, input).cloned())
    }

    /// Remember a classified failure (the ledger keeps only permanent
    /// ones) and note its code against the task's stats.
    pub fn record_failure(
        &self,
        task_id: &str,
        tool: &str,
        input: &Value,
        failure: &ClassifiedFailure,
    ) {
        if let Ok(mut ledger) = self.failed_signatures.lock() {
            ledger.record(tool, input, failure);
        }
        if let Ok(mut stats) = self.task_stats.lock() {
            stats
                .entry(task_id.to_string())
                .or_default()
                .error_codes
                .push(failure.code.as_str().to_string());
        }
    }

    /// Note a skipped duplicate input against the task's stats.
    pub fn record_skip(&self, task_id: &str) {
        if let Ok(mut stats) = self.task_stats.lock() {
            let entry = stats.entry(task_id.to_string()).or_default();
            entry.skipped_duplicates += 1;
            entry
                .error_codes
                .push(ExecutionErrorCode::DuplicateAction.as_str().to_string());
        }
    }

    /// Note how many lines a task ingested.
    pub fn record_ingest(&self, task_id: &str, lines: usize) {
        if let Ok(mut stats) = self.task_stats.lock() {
            stats.entry(task_id.to_string()).or_default().ingested_lines = lines;
        }
    }

    /// The stats recorded for one task.
    pub fn stats_for(&self, task_id: &str) -> TaskRunStats {
        self.task_stats
            .lock()
            .ok()
            .and_then(|stats| stats.get(task_id).cloned())
            .unwrap_or_default()
    }

    /// A snapshot of the recorded scope decisions (for metrics).
    pub fn decisions_snapshot(&self) -> Option<ScopeDecisionLog> {
        self.decisions.lock().ok().map(|log| log.clone())
    }

    /// Persist the decision log and the failed-signature ledger.
    pub fn flush(&self, dir: &Path) -> Result<()> {
        // The scope-decision log is the audit trail for every run, with
        // or without a program file: "which rule decided this target"
        // must be answerable after the fact.
        if let Ok(log) = self.decisions.lock() {
            log.save(dir)?;
        }
        if let Ok(ledger) = self.failed_signatures.lock() {
            ledger.save(dir)?;
        }
        Ok(())
    }
}

/// Reconcile per-call crash journals with the last phase snapshot. Disk
/// journals can be newer, and retain an in-flight call as indeterminate.
async fn restore_execution_audits(orchestrator: &BugBountyOrchestrator, dir: &Path) -> Result<()> {
    let audit_dir = dir.join("coverage");
    if !audit_dir.exists() {
        return Ok(());
    }
    let mut audits: BTreeMap<String, TaskCoverage> = orchestrator
        .execution_coverage
        .read()
        .await
        .iter()
        .cloned()
        .map(|entry| (entry.input_manifest.clone(), entry))
        .collect();
    for entry in std::fs::read_dir(&audit_dir)? {
        let path = entry?.path();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json")
            || name.ends_with(".inputs.json")
        {
            continue;
        }
        let audit: TaskCoverage =
            serde_json::from_slice(&std::fs::read(&path)?).map_err(|err| {
                // Same contract as a corrupt state.json: quarantine and
                // abort. Skipping the audit could replay an in-flight
                // one-shot input whose indeterminate outcome only this
                // journal recorded.
                match quarantine_corrupt_file(&path) {
                    Some(quarantined) => anyhow!(
                        "invalid execution audit {} ({err}); quarantined to {}. \
                         Review it before resuming — its task may hold an \
                         indeterminate in-flight input that must not replay",
                        path.display(),
                        quarantined.display()
                    ),
                    None => anyhow!(
                        "invalid execution audit {} ({err}) and it could not be \
                         quarantined; move it aside manually after review — its \
                         task may hold an indeterminate in-flight input",
                        path.display()
                    ),
                }
            })?;
        if audit.target == orchestrator.target {
            audits.insert(audit.input_manifest.clone(), audit);
        }
    }
    *orchestrator.execution_coverage.write().await = audits.into_values().collect();
    Ok(())
}

/// Resolve interrupted coverage journals on resume.
///
/// An attempt whose `in_flight_input_index` is set was cut off mid-call:
/// the input may or may not have executed, so its outcome is
/// indeterminate — and `execute_task` refuses any task with such an
/// attempt, which made a resumed run error on that task forever
/// (nothing ever cleared the flag). Resolution moves the in-flight
/// index into the deferred set, clears the flag and records the stop
/// reason; the input is NOT replayed here — a one-shot setup call must
/// never be silently re-executed, and the report already renders
/// deferred inputs as open work requiring review before any retry.
/// The resolved journal is written back to its `coverage/*.json` audit
/// file (derived from the attempt's manifest name) so the next resume
/// sees the resolved state instead of re-resolving it. Returns the
/// task ids whose journals were resolved.
async fn reconcile_resume(orchestrator: &BugBountyOrchestrator, dir: &Path) -> Result<Vec<String>> {
    let mut resolved = Vec::new();
    let mut attempts = orchestrator.execution_coverage.write().await;
    for attempt in attempts.iter_mut() {
        let Some(index) = attempt.in_flight_input_index.take() else {
            continue;
        };
        if !attempt.deferred_input_indices.contains(&index) {
            attempt.deferred_input_indices.push(index);
        }
        attempt.deferred_input_indices.sort_unstable();
        attempt.stop_reason = format!(
            "input {index} interrupted by a previous run; outcome indeterminate, deferred for review (was: {})",
            attempt.stop_reason
        );
        // The audit file shares the manifest's prefix: the manifest is
        // `coverage/{prefix}.inputs.json`, the audit `coverage/{prefix}.json`.
        if let Some(base) = attempt.input_manifest.strip_suffix(".inputs.json") {
            atomic_write(
                &dir.join(format!("{base}.json")),
                &serde_json::to_vec_pretty(&*attempt)?,
            )?;
        } else {
            crate::alphacode_logging::warn(&format!(
                "cannot persist reconciled journal for task {}: unexpected manifest {}",
                attempt.task_id, attempt.input_manifest
            ));
        }
        crate::alphacode_logging::warn(&format!(
            "task {}: input {} had an indeterminate outcome after interruption; deferred, not replayed",
            attempt.task_id, index
        ));
        resolved.push(attempt.task_id.clone());
    }
    Ok(resolved)
}

// --- target hydration ----------------------------------------------------------

/// A URL recovered from prior task output, trimmed to the address itself.
///
/// httpx decorates lines (`https://host [200] [Title]`) and crawler output can
/// carry annotations. Taking the first whitespace-delimited token keeps the
/// round-trip honest: downstream tools receive a URL they can actually use.
fn clean_url_line(line: &str) -> Option<String> {
    // `split_whitespace` already skips surrounding whitespace; a leading
    // trim here is redundant and clippy-flagged.
    let token = line.split_whitespace().next()?;
    if token.starts_with("http://") || token.starts_with("https://") {
        Some(token.trim_end_matches(',').to_string())
    } else {
        None
    }
}

/// The target's root URL, used as the fallback seed when nothing else ran.
fn target_root(target: &str) -> String {
    let trimmed = target.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    }
}

/// Everything the hydration step needs about what previous phases found.
#[derive(Debug, Default, Clone)]
struct Seeds {
    /// Live HTTP URLs, from the http-probe task's result first.
    live: Vec<String>,
    /// URLs carrying query parameters, prioritized for injection work.
    with_params: Vec<String>,
    /// Every URL seen, deduplicated.
    all_urls: Vec<String>,
}

/// Build the seed set from completed task results and the URL accumulator.
async fn collect_seeds(orchestrator: &BugBountyOrchestrator, run: &WorkflowRun) -> Seeds {
    let mut live = Vec::new();
    let mut with_params = Vec::new();
    let mut all_urls = Vec::new();
    let mut seen_live = HashSet::new();
    let mut seen_params = HashSet::new();
    let mut seen_all = HashSet::new();
    let tasks = orchestrator.tasks.read().await;
    let mut results: Vec<_> = tasks
        .values()
        .filter(|task| task.completed && task.result.is_some())
        .collect();
    // Stable priority and task identity determine capped selection, never the
    // randomized iteration order of a HashMap.
    results.sort_by(|a, b| {
        let a_live = matches!(a.tool.as_str(), "httpx" | "httprobe");
        let b_live = matches!(b.tool.as_str(), "httpx" | "httprobe");
        b_live
            .cmp(&a_live)
            .then_with(|| a.priority.cmp(&b.priority))
            .then_with(|| a.id.cmp(&b.id))
    });
    for task in results {
        let only_live = matches!(task.tool.as_str(), "httpx" | "httprobe");
        for line in task.result.as_deref().unwrap_or_default().lines() {
            if let Some(url) = clean_url_line(line) {
                if url.contains('?') && seen_params.insert(url.clone()) {
                    with_params.push(url.clone());
                }
                if only_live && seen_live.insert(url.clone()) {
                    live.push(url.clone());
                }
                if seen_all.insert(url.clone()) {
                    all_urls.push(url);
                }
            }
        }
    }
    drop(tasks);
    let mut discovered: Vec<_> = orchestrator.urls.read().await.iter().cloned().collect();
    discovered.sort();
    for item in discovered {
        if let Some(url) = clean_url_line(&item) {
            if url.contains('?') && seen_params.insert(url.clone()) {
                with_params.push(url.clone());
            }
            if seen_all.insert(url.clone()) {
                all_urls.push(url);
            }
        }
    }
    // Fail closed on scope before any of this becomes a scanner input.
    // Seeds are harvested from tool output and shared accumulators, which
    // can contain out-of-scope hosts; only the dnsx branch filtered them
    // before, leaving nuclei/sqlmap/dalfox/ffuf hydration unfiltered.
    // The effective policy is the program's when one governs the run.
    // Every distinct seed host gets its decision recorded first, so the
    // run can prove afterwards that nothing was tested undecided.
    {
        let mut decided_hosts = HashSet::new();
        for url in all_urls.iter().chain(live.iter()).chain(with_params.iter()) {
            if let Some(host) = crate::alphacode_security_core::scope_gate::normalize_host(url)
                && decided_hosts.insert(host.clone())
            {
                run.record_decision(&host);
            }
        }
    }
    let policy = &run.policy;
    live.retain(|url| scope_allows(policy, url));
    with_params.retain(|url| scope_allows(policy, url));
    all_urls.retain(|url| scope_allows(policy, url));
    if all_urls.is_empty() {
        all_urls.push(target_root(&orchestrator.target));
    }
    Seeds {
        live,
        with_params,
        all_urls,
    }
}

/// Dedup + cap helper preserving discovery order.
fn cap_unique(items: &[&String], cap: usize) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if out.len() >= cap {
            break;
        }
        if seen.insert(item.as_str()) {
            out.push((*item).clone());
        }
    }
    out
}

/// Rank key for probe seeds: URLs carrying query parameters are where
/// reflected/stored injection probes pay off, so they go first; then
/// URLs with an id-shaped final segment; then everything else. Stable,
/// so equal-ranked seeds keep discovery order.
fn seed_rank(url: &str) -> u8 {
    if url.contains('?') && url.contains('=') {
        0
    } else if url
        .rsplit('/')
        .next()
        .is_some_and(|seg| !seg.is_empty() && seg.bytes().any(|b| b.is_ascii_digit()))
    {
        1
    } else {
        2
    }
}

/// `cap_strings` with signal-ranked ordering (see `seed_rank`).
fn cap_strings_ranked(items: Vec<String>, cap: usize) -> Vec<String> {
    let mut items = items;
    items.sort_by_key(|url| seed_rank(url));
    cap_strings(items, cap)
}

/// Odd but common shape: most of these seeds passed as `Vec<String>`.
fn cap_strings(items: Vec<String>, cap: usize) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if out.len() >= cap {
            break;
        }
        if seen.insert(item.clone()) {
            out.push(item);
        }
    }
    out
}

/// Materialise an embedded wordlist into the output dir (once per run).
fn materialise_wordlist(dir: &Path, name: &str, entries: &[&str]) -> Result<PathBuf> {
    let path = dir.join(name);
    if !path.exists() {
        atomic_write(&path, entries.join("\n").as_bytes())?;
    }
    Ok(path)
}

/// Insert a per-call timeout override when the tool models one; the
/// orchestrator's `estimated_duration` reflects the whole task, and a bounded
/// call keeps each seed inside that envelope.
fn seed_call_timeout(obj: &mut serde_json::Map<String, Value>, secs: u64) {
    obj.entry("timeout".to_string())
        .or_insert_with(|| serde_json::json!(secs));
}

/// Build the concrete tool-call inputs for a task.
///
/// Returns one Value per invocation. Single-URL tools (katana, sqlmap,
/// gobuster, …) fan out over a capped seed list; list-tolerant tools (httpx,
/// nuclei, corsy, …) get one call carrying the hydrated list.
async fn build_tool_inputs(
    task: &BountyTask,
    orchestrator: &BugBountyOrchestrator,
    dir: &Path,
    seeds: &Seeds,
    run: &WorkflowRun,
) -> Result<Vec<Value>> {
    let target = orchestrator.target.trim().to_string();
    let root = target_root(&target);
    let mut params = task.params.clone();

    // The orchestrator's `status_codes: true` would be rejected by httpx's
    // deserializer (it models an enum string); give it a real code list.
    if let Some(obj) = params.as_object_mut()
        && obj.get("status_codes").is_some_and(Value::is_boolean)
    {
        obj.insert(
            "status_codes".to_string(),
            Value::String("200,204,301,302,400,401,403,404,405,500,502,503".to_string()),
        );
    }

    match (task.tool.as_str(), task.id.as_str()) {
        ("dnsx", _) => {
            // dnsx resolves DNS names: it gets the target's bare host,
            // never the raw target string (a URL is not resolvable, and
            // feeding one made the benchmark run's dnsx "succeed" on its
            // own version banner without resolving anything).
            let dns_host = orchestrator.target_profile.dns_host.clone();
            let mut targets = if task.id == "surface_dns_watch" {
                substrate_subdomains(orchestrator, run).await
            } else {
                Vec::new()
            };
            let policy = &run.policy;
            // Subdomain enumeration only contributes hosts an explicit rule
            // forbids dropping; `Pending` is kept because a bare host against a
            // URL-prefix policy can never be anything else, and there is no
            // `Denied` for it to be mistaken for. Previously a
            // `retain(Allowed)` filter blanked every IP-literal target's list,
            // so dnsx failed with "no inputs hydrated".
            targets.retain(|host| {
                !matches!(
                    crate::alphacode_security_core::decide(policy, host),
                    crate::alphacode_security_core::ScopeDecision::Denied { .. }
                )
            });
            // The target's own host is in scope by construction: the run was
            // classified and scoped from it, and dnsx only ever receives the
            // bare host (never the raw URL, which is not resolvable). It is
            // always resolvable evidence the run owns, so it is guaranteed
            // present regardless of what enumeration produced.
            if !targets.iter().any(|host| host == &dns_host) {
                targets.insert(0, dns_host);
            }
            if let Some(obj) = params.as_object_mut() {
                obj.remove("domain");
                obj.insert("json_output".into(), Value::Bool(true));
                obj.insert("cname".into(), Value::Bool(true));
                obj.insert("a".into(), Value::Bool(true));
                obj.insert("targets".into(), serde_json::to_value(targets)?);
            }
            Ok(vec![params])
        }
        ("httpx", _)
            if task
                .params
                .get("auth_matrix")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false) =>
        {
            // Any task that declares an auth matrix gets the matrix
            // hydration, not only the built-in `matrix_auth_states`: the
            // cross-actor follow-up generated from an IDOR finding also
            // declares `auth_matrix: true` (with a peer actor), and it used
            // to fall into the generic httpx branch — a plain probe with
            // no matrix semantics at all. The attempt's coverage record
            // carries the task's declared actor, so the dashboard can
            // complete the cross-actor cell this pass exists to test.
            // Endpoints first (where auth differentials matter), live hosts
            // second. The credential side of the matrix needs configured
            // credentials — none exist here — so this call records the
            // unauthenticated state explicitly as such.
            let mut seeds_vec = collect_all_urls(seeds);
            seeds_vec.truncate(MATRIX_TARGET_CAP);
            if seeds_vec.is_empty() {
                return Err(anyhow::Error::new(BountyError::prerequisite_not_met(
                    task.id.clone(),
                    "no endpoints discovered yet; the auth matrix needs the surface phase first",
                )));
            }
            if let Some(obj) = params.as_object_mut() {
                obj.remove("url");
                obj.remove("auth_matrix");
                obj.insert(
                    "targets".to_string(),
                    Value::Array(seeds_vec.into_iter().map(Value::String).collect()),
                );
            }
            Ok(vec![params])
        }
        ("httpx", _) => {
            // httpx is the task that produces the live list. Seed it with the
            // discovered subdomains so the probe is not a one-URL stub.
            let mut listed = substrate_subdomains(orchestrator, run).await;
            listed.extend(seeds.live.iter().cloned());
            let listed = cap_strings(listed, HTTPX_TARGET_CAP);
            if listed.is_empty() {
                return Err(anyhow::Error::new(BountyError::prerequisite_not_met(
                    task.id.clone(),
                    "no targets for httpx — reconnaissance found nothing",
                )));
            }
            if let Some(obj) = params.as_object_mut() {
                obj.remove("targets");
                obj.insert(
                    "targets".to_string(),
                    Value::Array(listed.into_iter().map(Value::String).collect()),
                );
            }
            Ok(vec![params])
        }
        ("httprobe", _) => {
            if let Some(obj) = params.as_object_mut() {
                obj.remove("targets");
                obj.insert(
                    "targets".to_string(),
                    Value::Array(
                        substrate_subdomains(orchestrator, run)
                            .await
                            .into_iter()
                            .map(Value::String)
                            .collect(),
                    ),
                );
            }
            Ok(vec![params])
        }
        ("katana", _) => {
            // katana takes exactly one seed URL per call.
            let mut seed_list = cap_strings(collect_all_urls(seeds), CRAWLER_SEED_CAP);
            if seed_list.is_empty() {
                seed_list.push(root.clone());
            }
            let mut inputs = Vec::new();
            for url in seed_list {
                let mut call = params.clone();
                if let Some(obj) = call.as_object_mut() {
                    obj.remove("url");
                    obj.remove("js_crawl"); // not a katana flag in this schema
                    obj.insert("url".to_string(), Value::String(url));
                    seed_call_timeout(obj, 60);
                }
                inputs.push(call);
            }
            Ok(inputs)
        }
        ("gau", _) | ("waybackurls", _) => {
            if let Some(obj) = params.as_object_mut() {
                // Archive tools enumerate a domain; the plan only
                // creates these tasks when the profile has one, and the
                // fallback here must agree with the plan.
                let domain = orchestrator
                    .target_profile
                    .recon_domain
                    .clone()
                    .unwrap_or_else(|| orchestrator.target_profile.dns_host.clone());
                obj.entry("domain".to_string())
                    .or_insert(Value::String(domain));
            }
            Ok(vec![params])
        }
        ("feroxbuster", _) => {
            let wordlist = materialise_wordlist(dir, "wordlist_paths.txt", PATH_WORDLIST)?;
            let mut seed_list = cap_strings(collect_all_urls(seeds), CRAWLER_SEED_CAP);
            if seed_list.is_empty() {
                seed_list.push(root.clone());
            }
            let mut inputs = Vec::new();
            for url in seed_list {
                let mut call = params.clone();
                if let Some(obj) = call.as_object_mut() {
                    obj.remove("url");
                    obj.insert("url".to_string(), Value::String(url));
                    obj.insert(
                        "wordlist".to_string(),
                        Value::String(wordlist.display().to_string()),
                    );
                    obj.insert("threads".to_string(), serde_json::json!(20));
                    seed_call_timeout(obj, 30);
                }
                inputs.push(call);
            }
            Ok(inputs)
        }
        ("gobuster", _) => {
            let wordlist = materialise_wordlist(dir, "wordlist_paths.txt", PATH_WORDLIST)?;
            let mut seed_list = cap_strings(collect_all_urls(seeds), DIR_SCAN_SEED_CAP);
            if seed_list.is_empty() {
                seed_list.push(root.clone());
            }
            let mut inputs = Vec::new();
            for url in seed_list {
                let mut call = params.clone();
                if let Some(obj) = call.as_object_mut() {
                    obj.remove("url");
                    obj.insert("url".to_string(), Value::String(url));
                    obj.insert(
                        "wordlist".to_string(),
                        Value::String(wordlist.display().to_string()),
                    );
                    obj.insert("threads".to_string(), serde_json::json!(20));
                }
                inputs.push(call);
            }
            Ok(inputs)
        }
        ("nuclei", _) => {
            let listed = cap_unique(
                &seeds
                    .live
                    .iter()
                    .chain(seeds.all_urls.iter())
                    .collect::<Vec<_>>(),
                NUCLEI_TARGET_CAP,
            );
            if listed.is_empty() {
                return Err(anyhow::Error::new(BountyError::prerequisite_not_met(
                    task.id.clone(),
                    "no live hosts to scan; run the surface phase first",
                )));
            }
            if let Some(obj) = params.as_object_mut() {
                obj.remove("target");
                obj.insert(
                    "target".to_string(),
                    Value::Array(listed.into_iter().map(Value::String).collect()),
                );
            }
            Ok(vec![params])
        }
        ("nikto", _) => {
            let mut seed_list = match seeds.live.is_empty() {
                true => vec![root.clone()],
                false => cap_strings(seeds.live.clone(), NIKTO_HOST_CAP),
            };
            if seed_list.is_empty() {
                seed_list.push(root.clone());
            }
            let inputs = seed_list
                .into_iter()
                .map(|url| {
                    let mut call = serde_json::json!({ "url": url });
                    // The literal above is always an object; if-let keeps
                    // that guarantee local instead of asserting it (W-18).
                    if let Some(object) = call.as_object_mut() {
                        seed_call_timeout(object, 120);
                    }
                    call
                })
                .collect();
            Ok(inputs)
        }
        ("dalfox", _) => {
            // XSS needs URLs with parameters when there are any; live hosts
            // are the honest fallback (dalfox will crawl the one seed).
            let base = if !seeds.with_params.is_empty() {
                seeds.with_params.clone()
            } else if !seeds.live.is_empty() {
                seeds.live.clone()
            } else {
                vec![root.clone()]
            };
            let inputs = cap_strings_ranked(base, XSS_SEED_CAP)
                .into_iter()
                .map(|url| {
                    let mut call = serde_json::json!({ "url": url });
                    // The literal above is always an object; if-let keeps
                    // that guarantee local instead of asserting it (W-18).
                    if let Some(object) = call.as_object_mut() {
                        seed_call_timeout(object, 30);
                    }
                    call
                })
                .collect();
            Ok(inputs)
        }
        ("corsy", _) | ("crlfuzz", _) => {
            let urls = cap_strings(collect_all_urls(seeds), MISC_URL_CAP);
            if urls.is_empty() {
                return Err(anyhow::Error::new(BountyError::prerequisite_not_met(
                    task.id.clone(),
                    "no URLs discovered yet",
                )));
            }
            if let Some(obj) = params.as_object_mut() {
                obj.remove("url");
                obj.insert(
                    "url".to_string(),
                    Value::Array(urls.into_iter().map(Value::String).collect()),
                );
            }
            Ok(vec![params])
        }
        ("sqlmap", _) => {
            let base = if !seeds.with_params.is_empty() {
                seeds.with_params.clone()
            } else if !seeds.live.is_empty() {
                seeds.live.clone()
            } else {
                vec![root.clone()]
            };
            let mut inputs = Vec::new();
            for url in cap_strings(base, SQLMAP_URL_CAP) {
                let mut call = params.clone();
                if let Some(obj) = call.as_object_mut() {
                    obj.remove("url");
                    obj.insert("url".to_string(), Value::String(url));
                }
                inputs.push(call);
            }
            Ok(inputs)
        }
        ("gospider", _) => {
            let urls = cap_strings(collect_all_urls(seeds), GOPIDER_SEED_CAP);
            if urls.is_empty() {
                return Err(anyhow::Error::new(BountyError::prerequisite_not_met(
                    task.id.clone(),
                    "no URLs discovered yet; the surface phase has not run",
                )));
            }
            if let Some(obj) = params.as_object_mut() {
                obj.remove("url");
                // gospider's schema flags JS source parsing as `jsluice`.
                obj.remove("js");
                obj.insert("jsluice".to_string(), Value::Bool(true));
                obj.insert(
                    "url".to_string(),
                    Value::Array(urls.into_iter().map(Value::String).collect()),
                );
            }
            Ok(vec![params])
        }
        ("ffuf", "surface_ffuf_params") => {
            let wordlist = materialise_wordlist(dir, "wordlist_params.txt", PARAM_WORDLIST)?;
            let mut seed_list = match seeds.live.is_empty() {
                true => vec![root.clone()],
                false => cap_strings(seeds.live.clone(), FFUF_ENDPOINT_CAP),
            };
            if seed_list.is_empty() {
                seed_list.push(root.clone());
            }
            let mut inputs = Vec::new();
            for url in seed_list {
                let mut call = params.clone();
                if let Some(obj) = call.as_object_mut() {
                    obj.remove("url");
                    // The orchestrator's matcher/sizes template fields are not
                    // part of ffuf's tool schema; drop them rather than feed
                    // deserializers types they did not declare.
                    obj.remove("matcher");
                    obj.remove("sizes");
                    obj.insert("url".to_string(), Value::String(format!("{url}/?FUZZ=1")));
                    obj.insert(
                        "wordlist".to_string(),
                        Value::String(wordlist.display().to_string()),
                    );
                    obj.insert("threads".to_string(), serde_json::json!(20));
                    seed_call_timeout(obj, 30);
                }
                inputs.push(call);
            }
            Ok(inputs)
        }
        ("ffuf", _) => {
            // Value-fuzzing: put FUZZ where a path segment goes, on live hosts
            // (or known endpoints when parameter fuzzing already ran).
            let wordlist = materialise_wordlist(dir, "wordlist_paths.txt", PATH_WORDLIST)?;
            let mut seed_list = if !seeds.with_params.is_empty() {
                cap_strings(seeds.with_params.clone(), FFUF_ENDPOINT_CAP)
            } else {
                cap_strings(seeds.live.clone(), FFUF_ENDPOINT_CAP)
            };
            if seed_list.is_empty() {
                seed_list.push(root.clone());
            }
            let mut inputs = Vec::new();
            for url in seed_list {
                let mut call = params.clone();
                if let Some(obj) = call.as_object_mut() {
                    obj.remove("url");
                    // The orchestrator's matcher/sizes template fields are not
                    // part of ffuf's tool schema; drop them.
                    obj.remove("matcher");
                    obj.remove("sizes");
                    obj.insert("url".to_string(), Value::String(format!("{url}/FUZZ")));
                    obj.insert(
                        "wordlist".to_string(),
                        Value::String(wordlist.display().to_string()),
                    );
                    obj.insert("threads".to_string(), serde_json::json!(20));
                    seed_call_timeout(obj, 30);
                }
                inputs.push(call);
            }
            Ok(inputs)
        }
        _ => Ok(vec![params]),
    }
}

/// Merge every URL source into one deduplicated candidate list.
fn collect_all_urls(seeds: &Seeds) -> Vec<String> {
    let mut seen = HashSet::new();
    seeds
        .live
        .iter()
        .chain(&seeds.all_urls)
        .filter(|url| seen.insert(url.as_str()))
        .cloned()
        .collect()
}

/// Deterministic fallback seed selection. Discovery does not establish
/// scope, so every discovered subdomain is checked against the session
/// policy before it may become a target.
async fn substrate_subdomains(
    orchestrator: &BugBountyOrchestrator,
    run: &WorkflowRun,
) -> Vec<String> {
    let root = target_root(&orchestrator.target);
    let policy = &run.policy;
    let mut out = vec![root.clone()];
    let mut seen = HashSet::from([root]);
    let mut subs: Vec<_> = orchestrator
        .subdomains
        .read()
        .await
        .iter()
        .cloned()
        .collect();
    subs.sort();
    for sub in subs {
        if out.len() >= HTTPX_TARGET_CAP {
            break;
        }
        if !sub.is_empty() && scope_allows(policy, &sub) {
            let url = format!("https://{sub}");
            if seen.insert(url.clone()) {
                out.push(url);
            }
        }
    }
    out
}

// --- execution -----------------------------------------------------------------

/// One tool execution outcome for the run report.
#[derive(Debug)]
pub struct TaskOutcome {
    pub task_id: String,
    pub ok: bool,
    /// The task produced output but its coverage is incomplete (failed or
    /// deferred inputs). Distinct from `ok == false`: the run learned from
    /// it, but no one should treat the surface as fully tested.
    pub partial: bool,
    pub note: String,
    /// Typed error category for a failed task (`BountyError::category`,
    /// e.g. `tool_timeout`), when the failure carried a typed error.
    /// Surfaced in the report and the CLI JSON so a failure can be
    /// triaged without re-parsing the note.
    pub error_category: Option<String>,
    /// The structured summary of the task's tool run (counts, taxonomy
    /// error codes, artifact paths), built from its coverage audit. This
    /// is what reports and reasoning consume instead of raw tool output.
    pub summary: Option<ToolRunSummary>,
}

fn truncate_utf8_bytes(text: &mut String, max_bytes: usize) {
    if text.len() > max_bytes {
        let mut end = max_bytes;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
}

/// The concrete endpoints one hydrated tool call will touch, extracted
/// from its parameter shape (`url`, `targets`, `domain`, or a bare string
/// input). Anchors the attempt's coverage records to real endpoints
/// instead of the aggregate hunt target.
fn input_endpoints(input: &Value) -> Vec<String> {
    match input {
        Value::String(s) => vec![s.clone()],
        Value::Object(obj) => {
            if let Some(url) = obj.get("url").and_then(Value::as_str) {
                return vec![url.to_string()];
            }
            if let Some(targets) = obj.get("targets").and_then(Value::as_array) {
                return targets
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
            }
            if let Some(domain) = obj.get("domain").and_then(Value::as_str) {
                return vec![domain.to_string()];
            }
            Vec::new()
        }
        _ => Vec::new(),
    }
}

/// Execute one orchestrator task: hydrate its parameters from the current
/// state, run the tool against every hydrated input, persist raw output, and
/// return the text `complete_task` should ingest.
///
/// The returned string is deliberately shaped for
/// `ingest_tool_output`: a bounded aggregate is saved to `<task_id>.txt`,
/// per-call returned output is retained under `coverage/`, and URL-class
/// ingest text carries one cleaned URL per line. Tool capture limits apply.
async fn execute_task(
    task: &BountyTask,
    orchestrator: &BugBountyOrchestrator,
    ctx: &ToolContext,
    dir: &Path,
    run: &WorkflowRun,
) -> Result<String> {
    let interrupted = {
        let coverage = orchestrator.execution_coverage.read().await;
        coverage
            .iter()
            .find(|attempt| {
                attempt.target == orchestrator.target
                    && attempt.task_id == task.id
                    && attempt.in_flight_input_index.is_some()
            })
            .map(|attempt| {
                (
                    attempt.in_flight_input_index,
                    attempt.input_manifest.clone(),
                )
            })
    };
    if let Some((index, manifest)) = interrupted {
        return Err(anyhow::Error::new(BountyError::prerequisite_not_met(
            task.id.clone(),
            format!(
                "prior input {index:?} has an indeterminate outcome; inspect actual state and resolve its coverage journal before replay; manifest: {manifest}"
            ),
        )));
    }
    // Resolve the task's tool to an installed binary before hydrating inputs.
    // The executor used to run `task.tool` verbatim, so a missing scanner
    // failed every attempted call with a raw spawn error, and the
    // orchestrator's documented fallback chain was never consulted.
    let tool = orchestrator.resolve_tool(&task.tool).await;
    if tool != task.tool
        && !crate::alphacode_app_core::tool::bounty_bridge::SUPPORTED_TASK_TOOLS
            .contains(&tool.as_str())
    {
        return Err(anyhow::Error::new(BountyError::tool_not_found(
            task.tool.clone(),
            Some(format!("alphacode bugbounty install {}", task.tool)),
            vec![tool.clone()],
        )));
    }
    if tool == task.tool
        && !matches!(
            crate::alphacode_app_core::bugbounty_doctor::which(&task.tool),
            crate::alphacode_app_core::bugbounty_doctor::ToolStatus::Present { .. }
        )
    {
        return Err(anyhow::Error::new(BountyError::tool_not_found(
            task.tool.clone(),
            Some(format!("alphacode bugbounty install {}", task.tool)),
            Vec::new(),
        )));
    }
    if tool != task.tool {
        crate::alphacode_logging::info(&format!(
            "{}: tool '{}' unavailable, running fallback '{}'",
            task.id, task.tool, tool
        ));
    }

    // Compatibility preflight: probe the resolved binary once per run
    // and refuse to execute against a tool that is not the tool the
    // pipeline expects (the Python/ProjectDiscovery `httpx` mix-up) or
    // is too old for its parameter set. This runs before any input is
    // hydrated, so an incompatible tool fails once, typed, instead of
    // failing every call with an unsupported-flag error.
    let probe = run.probe(&tool).await;
    if let Some(failure) = probe.failure() {
        return Err(anyhow::Error::new(failure.into_bounty_error(&tool)));
    }

    let seeds = collect_seeds(orchestrator, run).await;
    let inputs = build_tool_inputs(task, orchestrator, dir, &seeds, run).await?;
    if inputs.is_empty() {
        return Err(anyhow::Error::new(BountyError::prerequisite_not_met(
            task.id.clone(),
            format!(
                "no {} inputs hydrated — run the prerequisite phase first",
                task.tool
            ),
        )));
    }

    use sha2::{Digest, Sha256};
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let identity = hex::encode(Sha256::digest(task.id.as_bytes()));
    let prefix = format!("{}-{stamp}", &identity[..16]);
    let audit_dir = dir.join("coverage");
    std::fs::create_dir_all(&audit_dir)?;
    let manifest_name = format!("coverage/{prefix}.inputs.json");
    atomic_write(
        &dir.join(&manifest_name),
        &serde_json::to_vec_pretty(&inputs)?,
    )?;
    let audit_path = audit_dir.join(format!("{prefix}.json"));
    let mut coverage = TaskCoverage {
        target: orchestrator.target.clone(),
        task_id: task.id.clone(),
        // Attribution stays with the tool the task declared; the binary
        // that actually ran rides along as `resolved_tool` when tool
        // resolution substituted a fallback.
        tool: task.tool.clone(),
        resolved_tool: (tool != task.tool).then(|| tool.clone()),
        inputs_planned: inputs.len(),
        inputs_attempted: 0,
        successful_calls: 0,
        in_flight_input_index: None,
        failed_input_indices: Vec::new(),
        deferred_input_indices: (0..inputs.len()).collect(),
        omitted_observation_lines: 0,
        aggregate_output_truncated: false,
        stop_reason: "execution interrupted before completion".to_string(),
        input_manifest: manifest_name,
        raw_artifacts: Vec::new(),
        actor: task
            .params
            .get("actor")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        input_endpoints: inputs.iter().map(input_endpoints).collect(),
        finished_at: None,
    };
    // The audit exists before the first external call, so an interrupted run
    // leaves an explicit unresolved attempt rather than silently losing it.
    atomic_write(&audit_path, &serde_json::to_vec_pretty(&coverage)?)?;
    let is_url_tool = URL_LINE_TOOLS.contains(&tool.as_str());
    let mut raw_text = String::new();
    let mut lines = Vec::new();
    let mut seen_lines = HashSet::new();
    let mut consecutive_failures = 0u32;
    let mut stop_reason = "all hydrated calls attempted".to_string();
    // The first failed call usually names the cause (a missing binary
    // fails every call the same way); it is what the all-failed return
    // reports, with the aggregate as context.
    let mut first_error: Option<anyhow::Error> = None;
    for (i, input) in inputs.iter().enumerate() {
        coverage.inputs_attempted = i + 1;
        coverage.deferred_input_indices = (i + 1..inputs.len()).collect();
        // Never replay a permanently failed invocation: the ledger is
        // consulted before the call, so a resumed run — or a later wave
        // of this one — does not re-send traffic that already failed for
        // a reason a retry cannot fix.
        if let Some(prior) = run.prior_failure(&tool, input) {
            coverage.failed_input_indices.push(i);
            run.record_skip(&task.id);
            if first_error.is_none() {
                first_error = Some(anyhow!(
                    "{}: input {i} not re-attempted; it failed permanently in a prior run ({}: {})",
                    tool,
                    prior.code,
                    prior.detail
                ));
            }
            atomic_write(&audit_path, &serde_json::to_vec_pretty(&coverage)?)?;
            continue;
        }
        // Validate the invocation against the probed tool before it
        // runs: an unsupported parameter fails here, once, typed as
        // INVALID_ARGUMENT / UNSUPPORTED_OPERATION, and is remembered.
        if let Some(cap) = crate::alphacode_app_core::bugbounty_tool_compat::capability(&tool) {
            let failures = validate_invocation(&cap, probe.version, input);
            if let Some(failure) = failures.into_iter().next() {
                coverage.failed_input_indices.push(i);
                run.record_failure(&task.id, &tool, input, &failure);
                if first_error.is_none() {
                    first_error = Some(anyhow::Error::new(failure.into_bounty_error(&tool)));
                }
                atomic_write(&audit_path, &serde_json::to_vec_pretty(&coverage)?)?;
                continue;
            }
        }
        coverage.in_flight_input_index = Some(i);
        atomic_write(&audit_path, &serde_json::to_vec_pretty(&coverage)?)?;
        let call_ctx = ToolContext {
            session_id: ctx.session_id.clone(),
            message_id: ctx.message_id.clone(),
            tool_call_id: format!("{}-{prefix}-{i}", ctx.tool_call_id),
            working_dir: ctx.working_dir.clone(),
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: ToolExecutionMode::Direct,
        };
        // Every call is bounded by an executor-side watchdog, not only by
        // the timeout some branches seed into the tool's own parameters:
        // a tool that ignores its timeout must not stall the whole wave.
        // The per-call budget is the task's estimated duration, clamped
        // to a sane envelope.
        let call_budget = std::time::Duration::from_secs(task.estimated_duration.clamp(30, 900));
        // The typed error rides alongside the transcript: the transcript
        // keeps the "[error] ..." rendering the report ingests, while
        // the typed error is what the all-failed return and the outcome
        // category are built from. A tool-layer error arrives as a plain
        // anyhow message (the tools stringify spawn failures), so it is
        // wrapped as a ToolExecution with the original kept as its
        // source — unless it already carries a typed payload.
        let (output, failed, call_error) =
            match tokio::time::timeout(call_budget, run_task_tool(&tool, input.clone(), call_ctx))
                .await
            {
                Ok(Ok(out)) => (out.output, false, None),
                Ok(Err(err)) => {
                    let transcript = format!("[error] {err}");
                    let typed = if err.downcast_ref::<BountyError>().is_some() {
                        err
                    } else {
                        anyhow::Error::new(BountyError::tool_execution_with_source(
                            tool.clone(),
                            err.to_string(),
                            err,
                        ))
                    };
                    (transcript, true, Some(typed))
                }
                Err(_) => (
                    format!(
                        "[error] tool call exceeded the per-call budget of {}s and was abandoned",
                        call_budget.as_secs()
                    ),
                    true,
                    Some(anyhow::Error::new(BountyError::tool_timeout(
                        tool.clone(),
                        call_budget.as_secs(),
                        None,
                    ))),
                ),
            };
        // Preserve the returned transcript separately before creating a bounded
        // aggregate. Tool-internal output limits still apply.
        let artifact = format!("coverage/{prefix}-{i}.txt");
        atomic_write(&dir.join(&artifact), output.as_bytes())?;
        coverage.raw_artifacts.push(artifact);
        coverage.in_flight_input_index = None;
        raw_text.push_str(&output);
        raw_text.push('\n');
        if failed {
            coverage.failed_input_indices.push(i);
            // Classify the failure into the execution taxonomy and let
            // the ledger remember it when it is permanent, so neither
            // this run nor a resumed one replays the same invocation.
            if let Some(err) = &call_error {
                let code = err
                    .downcast_ref::<BountyError>()
                    .map(classify_bounty_error)
                    .unwrap_or(ExecutionErrorCode::UnknownError);
                let failure = ClassifiedFailure::new(code, err.to_string());
                run.record_failure(&task.id, &tool, input, &failure);
            }
            consecutive_failures += 1;
        } else {
            coverage.successful_calls += 1;
            consecutive_failures = 0;
            for line in output.lines() {
                let text = if is_url_tool {
                    clean_url_line(line)
                } else {
                    let line = line.trim();
                    (!line.is_empty()).then(|| line.to_string())
                };
                if let Some(text) = text
                    && !seen_lines.contains(&text)
                {
                    if lines.len() < 2_000 {
                        seen_lines.insert(text.clone());
                        lines.push(text);
                    } else {
                        coverage.omitted_observation_lines += 1;
                    }
                }
            }
        }
        if raw_text.len() > 256 * 1024 {
            coverage.aggregate_output_truncated = true;
        }
        truncate_utf8_bytes(&mut raw_text, 256 * 1024);
        // Typed first: a ToolNotFound payload names the missing binary
        // without re-parsing the transcript. The tool layer still
        // stringifies spawn failures ("failed to run <tool>"), so the
        // transcript stays as the fallback until run_task_tool types
        // them — the fallback is what makes this check fire today.
        let binary_missing = failed
            && call_error.as_ref().is_some_and(|err| {
                err.downcast_ref::<BountyError>()
                    .is_some_and(|bounty| matches!(bounty, BountyError::ToolNotFound { .. }))
                    || err.to_string().contains("failed to run ")
            });
        let should_stop = binary_missing || consecutive_failures >= 2 || lines.len() >= 2_000;
        if should_stop {
            stop_reason = if binary_missing {
                "tool could not start"
            } else if consecutive_failures >= 2 {
                "consecutive tool failures"
            } else {
                "observation budget reached"
            }
            .to_string();
            coverage.stop_reason = stop_reason.clone();
        }
        if failed && first_error.is_none() {
            first_error = call_error;
        }
        atomic_write(&audit_path, &serde_json::to_vec_pretty(&coverage)?)?;
        if should_stop {
            break;
        }
    }
    coverage.stop_reason = stop_reason;
    coverage.finished_at = Some(chrono::Utc::now().to_rfc3339());
    atomic_write(&audit_path, &serde_json::to_vec_pretty(&coverage)?)?;
    let partial = coverage.is_partial();
    let successes = coverage.successful_calls;
    let failures = coverage.failed_input_indices.len();
    let deferred = coverage.deferred_input_indices.len();
    orchestrator.record_attempt(coverage).await;
    let raw_path = dir.join(format!("{}.txt", task.id));
    atomic_write(&raw_path, raw_text.as_bytes())?;
    if successes == 0 {
        // The first failure names the cause; the aggregate (deferred
        // count, audit path) rides as context on top of it, so the
        // rendered message is unchanged and the typed payload still
        // downcasts for the outcome category and retry decisions.
        if let Some(err) = first_error {
            return Err(err.context(format!(
                "{}: all attempted executions failed; {deferred} hydrated calls deferred; audit: {}",
                task.tool,
                audit_path.display()
            )));
        }
        return Err(anyhow!(
            "{}: all attempted executions failed; {deferred} hydrated calls deferred; audit: {}",
            task.tool,
            audit_path.display()
        ));
    }
    run.record_ingest(&task.id, lines.len());
    let ingest_text = lines.join("\n");
    let notice = if partial {
        format!(
            "\n{}: {successes} calls succeeded, {failures} failed, {deferred} deferred; audit: {}",
            crate::alphacode_app_core::bugbounty_orchestrator::PARTIAL_COVERAGE_MARKER,
            audit_path.display()
        )
    } else {
        String::new()
    };
    Ok(format!("{ingest_text}{notice}"))
}

/// Run the complete workflow against `output_dir`, phase by phase.
///
/// `resume` restores prior phases from `state.json` (skipping any task
/// already recorded as completed) before executing what remains. Every phase
/// boundary saves state, so a crash anywhere after phase one resumes at the
/// matching phase without re-running earlier work.
pub async fn run_workflow(
    orchestrator: &BugBountyOrchestrator,
    dir: &Path,
    resume: bool,
) -> Result<Vec<TaskOutcome>> {
    std::fs::create_dir_all(dir).map_err(|e| {
        anyhow::Error::new(BountyError::state_persistence(
            "create",
            format!("failed to create output directory {}: {e}", dir.display()),
            Some(dir.to_path_buf()),
        ))
    })?;

    if !resume && (dir.join(STATE_FILE).try_exists()? || dir.join("coverage").try_exists()?) {
        return Err(anyhow::Error::new(BountyError::configuration(
            format!(
                "output directory {} contains prior assessment state; use --resume or choose a fresh directory",
                dir.display()
            ),
            None,
        )));
    }

    // The reliability core loads before state: the program (if any)
    // determines the policy the snapshot fingerprint is checked against.
    let run = WorkflowRun::load(orchestrator, dir)?;
    if resume {
        match load_state_with_policy(orchestrator, dir, &run.policy).await {
            Ok(true) => {}
            Ok(false) => {
                // No prior state: initialize from the task graph below.
                orchestrator.initialize().await?;
            }
            Err(err) => {
                // A corrupt snapshot should not silently restart the whole
                // hunt — surface it so the caller can choose to rerun fresh.
                return Err(err);
            }
        }
    } else {
        orchestrator.initialize().await?;
    };
    restore_execution_audits(orchestrator, dir).await?;
    if resume {
        // The restored plan is repaired against the current target
        // profile before anything executes: a state file written by a
        // run that planned domain recon for a single-host target would
        // otherwise replay the same dead graph and starve identically.
        let removed = orchestrator.repair_plan_for_profile().await;
        if !removed.is_empty() {
            crate::alphacode_logging::info(&format!(
                "resume plan repair: removed {} task(s) the target profile does not plan: {}",
                removed.len(),
                removed.join(", ")
            ));
        }
        // Interrupted journals are resolved before anything executes:
        // until the in-flight flag is cleared `execute_task` refuses
        // the task outright. Partial tasks are then re-queued whole so
        // the phase loop re-runs them in this same run.
        let resolved = reconcile_resume(orchestrator, dir).await?;
        let requeued = orchestrator.retest_incomplete_tasks().await;
        if !resolved.is_empty() || !requeued.is_empty() {
            crate::alphacode_logging::info(&format!(
                "resume reconciliation: {} interrupted journal(s) resolved, {} partial task(s) re-queued for retest",
                resolved.len(),
                requeued.len()
            ));
        }
    }
    // Plan-time tool-availability binding: a task whose tool — and every
    // fallback in its chain — is missing would fail as `tool_not_found` at
    // run time; removing it now records a skip naming the install command
    // and releases its dependents, instead of failing one task at a time.
    // Done here rather than in `initialize` so plan construction stays a
    // pure function of the target, and after resume repair so a tool
    // uninstalled since the state was written cannot resurrect the task.
    let bound = orchestrator.bind_tool_availability().await;
    if !bound.is_empty() {
        crate::alphacode_logging::info(&format!(
            "plan-time tool availability: skipped {} task(s) whose tools are not installed: {}",
            bound.len(),
            bound.join(", ")
        ));
    }
    write_workflow_receipt(orchestrator, dir, "running", None).await?;
    let result = execute_workflow(orchestrator, dir, &run).await;
    match result {
        Ok(outcomes) => {
            let disposition = workflow_disposition(orchestrator).await;
            write_workflow_receipt(orchestrator, dir, disposition, None).await?;
            Ok(outcomes)
        }
        Err(error) => {
            if let Err(receipt_error) =
                write_workflow_receipt(orchestrator, dir, "workflow_error", None).await
            {
                return Err(error.context(format!(
                    "also failed to record workflow status: {receipt_error}"
                )));
            }
            Err(error)
        }
    }
}

async fn execute_workflow(
    orchestrator: &BugBountyOrchestrator,
    dir: &Path,
    run: &WorkflowRun,
) -> Result<Vec<TaskOutcome>> {
    // Every later phase re-reads live state; a restored run simply sees most
    // tasks already completed and executes only what remains.

    use sha2::{Digest, Sha256};
    let session_id = format!(
        "bounty:{}",
        hex::encode(Sha256::digest(format!(
            "{}:{}",
            orchestrator.target,
            std::fs::canonicalize(dir)?.display()
        )))
    );
    crate::engagement_runtime::ensure_started(
        &session_id,
        &format!("Assess {}", orchestrator.target),
    )?;
    let mut policy = run.policy.clone();
    let mut policy_text = String::new();
    for filename in ["program-policy.md", "policy.md", "scope.md"] {
        let path = dir.join(filename);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                policy_text.push_str(&text);
                policy_text.push('\n');
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => anyhow::bail!("Reading program policy {}: {error}", path.display()),
        }
    }
    if !policy_text.is_empty() {
        let rules =
            crate::alphacode_security_core::hunt_strategy::ProgramRules::parse(&policy_text);
        if let Some(rate) = rules.max_rate_rps {
            policy.max_rate_rps = rate;
        }
        *orchestrator.program_rules.write().await = rules;
    }
    crate::engagement_runtime::update(&session_id, |state| {
        state.policy = Some(policy.clone());
        // The status area shows the effective scope (P-7): every
        // in-scope pattern, with exclusions marked, not just the seed
        // target — what the operator confirmed at hunt start.
        let mut scope_lines: Vec<String> = policy
            .in_scope
            .iter()
            .map(|pattern| pattern.describe())
            .collect();
        scope_lines.extend(
            policy
                .out_of_scope
                .iter()
                .map(|pattern| format!("out: {}", pattern.describe())),
        );
        if scope_lines.is_empty() {
            scope_lines.push(orchestrator.target.clone());
        }
        state.research.scope = scope_lines;
        Ok(())
    })?;
    crate::logging::info(&format!(
        "EVENT event=BOUNTY_SCOPE target={} scope=\"{}\"",
        orchestrator.target,
        policy.summary()
    ));
    crate::tool::scope::set_session_scope(&session_id, Some(policy));
    let base_ctx = ToolContext {
        session_id: session_id.clone(),
        message_id: "orchestrator".to_string(),
        tool_call_id: "bugbounty".to_string(),
        working_dir: Some(dir.to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };

    let mut outcomes: Vec<TaskOutcome> = Vec::new();
    let wave_results = orchestrator
        .execute_hypothesis_tasks_checkpointed(
            |task: &BountyTask| {
                let task = task.clone();
                let ctx = base_ctx.clone();
                async move { execute_task(&task, orchestrator, &ctx, dir, run).await }
            },
            || async {
                let saved = save_state_with_policy(orchestrator, dir, &run.policy).await;
                // The findings ledger rides every checkpoint: a kill
                // after this point still leaves the run's findings and
                // journal on disk. A ledger failure is warned, not
                // fatal — the state save is the recovery-critical write.
                if let Err(error) = write_run_ledger(orchestrator, dir).await {
                    crate::alphacode_logging::warn(&format!(
                        "findings ledger write failed: {error}"
                    ));
                }
                saved
            },
        )
        .await;
    for (id, result) in wave_results {
        // The structured summary is built from the task's own
        // coverage audit and executor stats, and persisted as an
        // artifact: downstream consumers (report, CLI, reasoning)
        // read counts and codes, never the raw transcript.
        let stats = run.stats_for(&id);
        let summary = {
            let coverage = orchestrator.execution_coverage.read().await;
            coverage
                .iter()
                .rev()
                .find(|attempt| attempt.task_id == id)
                .map(|attempt| {
                    let mut summary = ToolRunSummary::from_coverage(
                        attempt,
                        stats.error_codes.clone(),
                        stats.ingested_lines,
                    );
                    summary.duplicates = stats.skipped_duplicates;
                    summary
                })
        };
        if let Some(summary) = &summary {
            let summaries_dir = dir.join("summaries");
            std::fs::create_dir_all(&summaries_dir)?;
            atomic_write(
                &summaries_dir.join(format!("{}.json", summary.task_id)),
                &serde_json::to_vec_pretty(&summary.to_json())?,
            )?;
        }
        match result {
            Ok(result_text) => {
                let note = result_text
                    .lines()
                    .rfind(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .to_string();
                let partial = note.contains(
                    crate::alphacode_app_core::bugbounty_orchestrator::PARTIAL_COVERAGE_MARKER,
                );
                outcomes.push(TaskOutcome {
                    task_id: id,
                    ok: true,
                    partial,
                    // Outcome notes are operator-facing output: any
                    // credential a tool echoed is masked before the
                    // note can reach a console, a report, or a log.
                    note: crate::alphacode_app_core::secret_management::redact_for_logs(&note)
                        .redacted,
                    error_category: None,
                    summary,
                });
            }
            Err(err) => outcomes.push(TaskOutcome {
                task_id: id.clone(),
                ok: false,
                partial: false,
                error_category: err
                    .downcast_ref::<BountyError>()
                    .map(|bounty| bounty.category().to_string()),
                note: crate::alphacode_app_core::secret_management::redact_for_logs(
                    &err.to_string(),
                )
                .redacted,
                summary,
            }),
        }
    }

    let intelligence = orchestrator.intelligence.read().await.clone();
    crate::engagement_runtime::update(&session_id, |state| {
        state.research.investigation = intelligence;
        Ok(())
    })?;
    *orchestrator.current_phase.write().await = BountyPhase::Reporting;
    save_state_with_policy(orchestrator, dir, &run.policy).await?;
    run.flush(dir)?;
    write_workflow_receipt(orchestrator, dir, "running", None).await?;

    let summaries: Vec<ToolRunSummary> = outcomes
        .iter()
        .filter_map(|outcome| outcome.summary.clone())
        .collect();
    write_report(orchestrator, dir, &outcomes, &summaries, run).await?;
    if let Err(error) = write_run_ledger(orchestrator, dir).await {
        crate::alphacode_logging::warn(&format!("findings ledger write failed: {error}"));
    }
    if let Some(state) = crate::engagement_runtime::read(&session_id)? {
        atomic_write(
            &dir.join("engagement.json"),
            &serde_json::to_vec_pretty(&state.summary())?,
        )?;
    }
    // The Reporting phase *is* the report generation above; a finished
    // run advances past it so its snapshot reads Complete. Before this,
    // a fully successful run was snapshotted as Reporting forever, and
    // the summary, snapshot and CLI disagreed about whether it finished.
    orchestrator.advance_phase().await?;
    save_state_with_policy(orchestrator, dir, &run.policy).await?;
    run.flush(dir)?;
    Ok(outcomes)
}

async fn write_workflow_receipt(
    orchestrator: &BugBountyOrchestrator,
    dir: &Path,
    status: &str,
    checkpointed_phase: Option<BountyPhase>,
) -> Result<()> {
    let mut pending_tasks: Vec<_> = orchestrator
        .tasks
        .read()
        .await
        .values()
        // Agent-directed jobs are a checklist for the agent, not runnable
        // probes; listing them here makes external automation wait forever.
        .filter(|task| !task.completed && !is_agent_directed_task_tool(&task.tool))
        .map(|task| task.id.clone())
        .collect();
    pending_tasks.sort();
    let path = dir.join("workflow-status.json");
    let last_checkpoint = match checkpointed_phase {
        Some(phase) => serde_json::json!({
            "phase": phase,
            "at": chrono::Utc::now(),
        }),
        None if status != "running" => {
            let prior: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
            prior["last_checkpoint"].clone()
        }
        None => Value::Null,
    };
    let receipt = serde_json::json!({
        "status": status,
        "updated_at": chrono::Utc::now(),
        "last_checkpoint": last_checkpoint,
        "pending_tasks": pending_tasks,
    });
    atomic_write(&path, &serde_json::to_vec_pretty(&receipt)?)
}

/// Persist the run's findings ledger (`findings.jsonl`) and run journal
/// (`run.json`) next to the workflow state.
///
/// Findings previously existed only inside `state.json` and the final
/// report: a run killed mid-flight left neither a readable findings
/// record nor a statement of what it had been doing. The ledger is
/// rewritten atomically at every checkpoint from the orchestrator's
/// current verified/candidate sets, so any exit — including a kill
/// between checkpoints — leaves the last checkpoint's findings on disk,
/// and the state `--resume` continues from is the same state the ledger
/// was written from. Ledger content passes through the same redaction
/// the report export uses: a proof exchange can carry credentials a
/// tool echoed.
pub async fn write_run_ledger(orchestrator: &BugBountyOrchestrator, dir: &Path) -> Result<()> {
    let verified = orchestrator.verified_findings.read().await;
    let candidates = orchestrator.vulnerabilities.read().await;
    let mut lines: Vec<String> = Vec::new();
    let mut verified_sorted: Vec<_> = verified.values().collect();
    verified_sorted.sort_by(|a, b| a.id.cmp(&b.id));
    for finding in verified_sorted {
        lines.push(serde_json::to_string(&serde_json::json!({
            "kind": "verified",
            "id": finding.id,
            "observations": finding.observations,
            "proof": finding.proof,
        }))?);
    }
    let mut candidate_sorted: Vec<_> = candidates.iter().collect();
    candidate_sorted.sort_by(|a, b| a.0.cmp(b.0));
    for (id, detail) in candidate_sorted {
        lines.push(serde_json::to_string(&serde_json::json!({
            "kind": "candidate",
            "id": id,
            "detail": detail,
        }))?);
    }
    drop(verified);
    drop(candidates);
    let ledger_text = redact_export(lines.join("\n"));
    atomic_write(&dir.join("findings.jsonl"), ledger_text.as_bytes())?;
    let summary = orchestrator.get_summary().await;
    let journal = serde_json::json!({
        "target": orchestrator.target,
        "target_profile": orchestrator.target_profile,
        "updated_at": chrono::Utc::now().to_rfc3339(),
        "tasks_completed": summary.completed_tasks,
        "tasks_total": summary.total_tasks,
        "verified_findings": summary.verified_findings_found,
        "candidates": summary.vulnerabilities_found,
        "urls": summary.urls_found,
        "subdomains": summary.subdomains_found,
    });
    atomic_write(&dir.join("run.json"), &serde_json::to_vec_pretty(&journal)?)?;
    Ok(())
}

/// Describe unresolved work after the executor returns without changing dispatch.
pub(crate) async fn workflow_disposition(orchestrator: &BugBountyOrchestrator) -> &'static str {
    match orchestrator.stop_decision(0).await {
        StopReason::Continue => "tasks_remaining",
        StopReason::SurfaceExhausted => "task_queue_completed",
        reason => reason.as_str(),
    }
}

/// Write a concise `report.md` next to the raw outputs.
///
/// It contains only what was actually observed: counts from the orchestrator,
/// per-task outcomes, and where each task's raw output lives. No severity
/// synthesis, no inferred findings.
/// Redact one export's serialized text through the secret-management
/// engine (R-10), in the same SessionExport scope the report uses.
/// The standalone JSON exports are shared artifacts exactly like
/// report.md; before this they were written raw while only the
/// markdown report was redacted.
fn redact_export(text: String) -> String {
    crate::alphacode_app_core::secret_management::global_redaction_engine()
        .redact(
            &text,
            crate::alphacode_app_core::secret_management::RedactionContext {
                scope: crate::alphacode_app_core::secret_management::RedactionScope::SessionExport,
                ..Default::default()
            },
        )
        .redacted
}

/// Adjudication inputs for the metrics scoreboard (R-9): the verdicts
/// recorded at finding finalization in the run's engagement state,
/// addressed by the same session id `execute_workflow` starts. An
/// absent or unreadable state leaves both inputs untracked.
fn adjudication_inputs_for_run(
    orchestrator: &BugBountyOrchestrator,
    dir: &Path,
) -> (Option<usize>, Option<usize>) {
    use sha2::{Digest, Sha256};
    let Ok(canonical) = std::fs::canonicalize(dir) else {
        return (None, None);
    };
    let session_id = format!(
        "bounty:{}",
        hex::encode(Sha256::digest(format!(
            "{}:{}",
            orchestrator.target,
            canonical.display()
        )))
    );
    match crate::engagement_runtime::read(&session_id) {
        Ok(Some(state)) => crate::engagement_runtime::adjudication_counts(
            &state.research.findings,
            &state.adjudications,
        ),
        _ => (None, None),
    }
}

async fn write_report(
    orchestrator: &BugBountyOrchestrator,
    dir: &Path,
    outcomes: &[TaskOutcome],
    summaries: &[ToolRunSummary],
    run: &WorkflowRun,
) -> Result<()> {
    // Audit is written before report finalization, including unresolved mapped cells.
    let gaps = orchestrator.gap_audit.read().await.clone();
    gaps.write_gaps(&dir.join("gaps.md"))?;
    let contradictions = orchestrator.evidence_contradictions().await;
    if !contradictions.is_empty() {
        return Err(anyhow::Error::new(BountyError::validation(
            "coverage",
            format!(
                "coverage contradicts control evidence: {}",
                contradictions.join("; ")
            ),
            None,
        )));
    }
    let summary = orchestrator.get_summary().await;
    let mut md = String::from("# Bug bounty run report\n\n");
    md.push_str(&format!("Target: {}\n", orchestrator.target));
    md.push_str(&format!(
        "Workflow disposition: {} · Pending tasks: {}\n",
        workflow_disposition(orchestrator).await,
        summary.pending_tasks,
    ));
    md.push_str(&format!(
        "Subdomains: {} · URLs: {} · Ports: {} · Services: {} · Candidates (unverified): {} · Verified findings: {}\n\n",
        summary.subdomains_found,
        summary.urls_found,
        summary.ports_found,
        summary.services_found,
        summary.vulnerabilities_found,
        summary.verified_findings_found,
    ));

    // Confirmed findings lead the report: a reader who only wants "what do I
    // file" reads this section and stops. Only findings that survived the
    // evidence gate are here; scanner candidates remain in their own section
    // below. Each entry names the expected/observed behavior and the evidence
    // the proof actually recorded, so the impact claim is traceable.
    {
        let verified = orchestrator.verified_findings().await;
        md.push_str("## Confirmed findings\n\n");
        if verified.is_empty() {
            md.push_str(
                "_No finding survived the evidence gate in this run. A zero here is not a \
                 statement that the target is clean — it is a statement that no reproduced, \
                 evidence-backed finding was recorded. See the coverage and blocked/negative \
                 sections for what was tested and what remains open._\n\n",
            );
        } else {
            for finding in &verified {
                md.push_str(&format!("### `{}`\n\n", finding.id));
                let proof = &finding.proof;
                if !proof.expected_behavior.trim().is_empty() {
                    md.push_str(&format!(
                        "- **Expected:** {}\n",
                        proof.expected_behavior.trim()
                    ));
                }
                if !proof.observed_behavior.trim().is_empty() {
                    md.push_str(&format!(
                        "- **Observed:** {}\n",
                        proof.observed_behavior.trim()
                    ));
                }
                if let Some(exchange) = &proof.test_exchange {
                    md.push_str(&format!(
                        "- **Test exchange:** {} {}\n",
                        exchange.method, exchange.url
                    ));
                }
                if !proof.reproduction.is_empty() {
                    md.push_str("- **Reproduction:**\n");
                    for step in &proof.reproduction {
                        md.push_str(&format!("  - {}\n", step.action));
                    }
                }
                if !finding.observations.is_empty() {
                    md.push_str("- **Evidence:**\n");
                    for observation in &finding.observations {
                        md.push_str(&format!("  - {observation}\n"));
                    }
                }
                md.push('\n');
            }
        }
    }

    if summary.vulnerabilities_found > 0 {
        md.push_str("## Vulnerability candidates (unverified)\n\n");
        let vulns = orchestrator.vulnerabilities.read().await;
        let mut keys: Vec<&String> = vulns.keys().collect();
        keys.sort();
        for key in keys {
            md.push_str(&format!("- `{key}` — {}\n", vulns[key]));
        }
        drop(vulns);
        md.push_str(
            "\nThese are keyword matches in scanner stdout, not findings. Each one must be \
             reproduced by hand (and supported by an actual recorded exchange) before it is \
             reported.\n",
        );
    }

    md.push_str("\n## Planned security coverage\n\n");
    md.push_str(&gaps.limitations_paragraph());
    md.push_str("\nSee `gaps.md` for the complete gap audit.\n");
    md.push_str("\n## Coverage and unresolved execution\n\n");
    md.push_str("Task completion means usable tool output was returned. It does not establish complete asset, authorization, or vulnerability coverage. Hydration caps, tool-internal limits and untested business flows still apply. Full discovered inventories remain in `state.json`.\n\n");
    {
        let tasks = orchestrator.tasks.read().await;
        let mut pending: Vec<_> = tasks.values().filter(|task| !task.completed).collect();
        pending.sort_by(|left, right| left.id.cmp(&right.id));
        for task in pending {
            md.push_str(&format!("- Pending task `{}`\n", task.id));
        }
    }
    let mut coverage = orchestrator.execution_coverage.read().await.clone();
    coverage.sort_by(|a, b| {
        a.task_id
            .cmp(&b.task_id)
            .then_with(|| a.input_manifest.cmp(&b.input_manifest))
    });
    for attempt in &coverage {
        let state = if attempt.is_partial() {
            "PARTIAL / requires disposition"
        } else {
            "hydrated calls finished"
        };
        md.push_str(&format!("- `{}`: {state}; {}/{} attempted, {} succeeded, {} failed, {} deferred, {} observation lines omitted; aggregate truncated: {}; reason: {}. Manifest: `{}`.\n", attempt.task_id, attempt.inputs_attempted, attempt.inputs_planned, attempt.successful_calls, attempt.failed_input_indices.len(), attempt.deferred_input_indices.len(), attempt.omitted_observation_lines, attempt.aggregate_output_truncated, attempt.stop_reason, attempt.input_manifest));
        if let Some(index) = attempt.in_flight_input_index {
            md.push_str(&format!("  - Input {index} has an indeterminate outcome after interruption. Inspect its state before repeating any write.\n"));
        }
    }
    if coverage.is_empty() {
        md.push_str("No per-call execution audit is available for these historical tasks; coverage is unknown.\n");
    }
    md.push_str("\nFailed and deferred inputs remain open work. A retry requires reviewing scope, budget and possible prior side effects; no automatic replay is authorized by this audit.\n");
    atomic_write(
        &dir.join("coverage.json"),
        &serde_json::to_vec_pretty(&coverage)?,
    )?;
    // Class-level accounting (I-13): which checklist classes this run
    // actually tried or confirmed, and — by name — which it never did.
    md.push('\n');
    md.push_str(&orchestrator.coverage_checklist_section().await);
    {
        let intelligence = orchestrator.intelligence.read().await;
        md.push_str("\n## Investigation intelligence\n\n");
        md.push_str(&format!(
            "{} canonical assets; {} investigation leads; {} assets without a validated investigation; {} chain experiments passing evidence checks.\n\n",
            intelligence.assets().len(), intelligence.leads().len(),
            intelligence.coverage_gaps().len(), intelligence.chain_transitions().len(),
        ));
        md.push_str("Scanner leads remain unverified until a controlled experiment passes the observed-exchange proof gate. Evidence checks establish the recorded differential; vulnerability impact and chain causality require independent review. A validated experiment does not imply complete coverage of an asset. Historical investigation state is retained on resume; current-process finding counts still require fresh proof.\n\n");
        for lead in intelligence.leads().values() {
            md.push_str(&format!(
                "- `{}`: {:?}; supporting artifacts: {}; contradictions: {}; blocker: {}.\n",
                lead.id,
                lead.status,
                lead.supporting.len(),
                lead.contradicting.len(),
                lead.blocker.as_deref().unwrap_or("none")
            ));
        }
    }
    md.push_str("\n## Task outcomes\n\n");
    for outcome in outcomes {
        let mark = if outcome.ok { "ok" } else { "failed" };
        let note = if outcome.note.is_empty() {
            "(no summary)"
        } else {
            &outcome.note
        };
        let category = outcome
            .error_category
            .as_deref()
            .map(|category| format!(" [{category}]"))
            .unwrap_or_default();
        md.push_str(&format!(
            "- `{}` — {mark}: {note}{category}\n",
            outcome.task_id
        ));
    }

    // Blocked / negative results, in the shape a reader can act on.
    //
    // A run that tested a class and found nothing has a *result*, and the
    // report has to say so with the disposition that distinguishes the four
    // cases callers previously conflated: ruled out (with the product fact or
    // observation that closes it), not tested (never reached), blocked (a
    // concrete prerequisite), and needs follow-up (a test that ran without
    // establishing either way). Emitting them under one "coverage" heading is
    // what made a correct negative read as an incomplete answer.
    {
        let audit = orchestrator.gap_audit.read().await;
        let stale = audit.cells().any(|cell| {
            cell.state == crate::alphacode_security_core::gap_audit::CellState::Unreached
        });
        if stale {
            md.push_str(
                "\n## Blocked / Negative Results\n\n\
                 Record one line per (surface, class) you could not settle. Use the disposition \
                 that matches what actually happened — do not merge them:\n\n\
                 ```\n\
                 - RULED OUT   <surface> / <class> — <the product fact or observation that \
                 closes it>\n\
                 - NOT TESTED  <surface> / <class> — <what was never reached, and why>\n\
                 - BLOCKED     <surface> / <class> — <the concrete prerequisite, and its reopen \
                 condition>\n\
                 - FOLLOW-UP   <surface> / <class> — <what the test established and what \
                 remains unknown>\n\
                 ```\n\n\
                 `RULED OUT` needs a reason; `NOT TESTED` needs the surface, not an apology; \
                 `BLOCKED` needs a prerequisite that could be satisfied. A class with no line \
                 is `NOT TESTED` by definition — silence is never a fifth state that means \
                 clean.\n",
            );
        }
    }

    // Structured tool summaries: the machine-readable shape of the run.
    // Reports and reasoning consume these counts and artifact paths;
    // the raw transcripts stay on disk as evidence.
    if !summaries.is_empty() {
        md.push_str("\n## Structured tool summaries\n\n");
        for summary in summaries {
            md.push_str(&format!("- {}\n", summary.one_line()));
        }
        let aggregate = crate::alphacode_app_core::bugbounty_summary::aggregate_run(
            summaries,
            summary.verified_findings_found,
        );
        md.push_str(&format!(
            "\n```json\n{}\n```\n",
            serde_json::to_string_pretty(&aggregate)?
        ));
        atomic_write(
            &dir.join("summaries.json"),
            redact_export(serde_json::to_string_pretty(&aggregate)?).as_bytes(),
        )?;
    }

    // The quality scoreboard, computed from this run's own records:
    // coverage audits, the scope decision log, and the submission
    // ledger. Rates with no denominator are reported as absent.
    {
        let coverage = orchestrator.execution_coverage.read().await.clone();
        let mut tested_targets: Vec<String> = coverage
            .iter()
            .flat_map(|attempt| attempt.input_endpoints.iter().flatten().cloned())
            .filter_map(|endpoint| {
                crate::alphacode_security_core::scope_gate::normalize_host(&endpoint)
            })
            .collect();
        tested_targets.sort();
        tested_targets.dedup();
        let decisions = run.decisions_snapshot().unwrap_or_default();
        let ledger = crate::alphacode_app_core::bugbounty_submission::SubmissionLedger::load(dir)
            .unwrap_or_default();
        // False-positive and duplicate inputs come from the verdicts
        // recorded at finding finalization in the run's engagement
        // state (R-9). When no state can be read they stay untracked,
        // so the rates are absent instead of a fabricated perfect 0.0.
        let (false_positives, duplicates) = adjudication_inputs_for_run(orchestrator, dir);
        let inputs = MetricsInputs {
            tested_targets,
            candidates: summary.vulnerabilities_found,
            validated: summary.verified_findings_found,
            false_positives,
            duplicates,
            interrupted_attempts: coverage
                .iter()
                .filter(|attempt| attempt.in_flight_input_index.is_some())
                .count(),
            recovered_attempts: 0,
        };
        let metrics = compute_metrics(&inputs, &coverage, &decisions, &[], &ledger);
        md.push_str("\n## Quality metrics\n\n");
        md.push_str(&format!(
            "```json\n{}\n```\n",
            serde_json::to_string_pretty(&metrics.to_json())?
        ));
        atomic_write(
            &dir.join("metrics.json"),
            redact_export(serde_json::to_string_pretty(&metrics.to_json())?).as_bytes(),
        )?;
    }

    md.push_str("\n## Raw output files\n\n");
    md.push_str("One bounded `<task_id>.txt` per task, `state.json` for `--resume`, `coverage.json` for attempt coverage, and `coverage/` for input manifests, per-call returned output and interruption journals. Tool-internal output limits still apply. Manifests and raw transcripts may contain sensitive target data; handle them like the engagement evidence.\n");
    // The report is a shared artifact: credentials a tool echoed into
    // its output are masked before the report is written. The raw
    // evidence files stay unmodified, on disk, local.
    let redacted = crate::alphacode_app_core::secret_management::global_redaction_engine().redact(
        &md,
        crate::alphacode_app_core::secret_management::RedactionContext {
            scope: crate::alphacode_app_core::secret_management::RedactionScope::SessionExport,
            ..Default::default()
        },
    );
    if redacted.has_redactions {
        let mut text = redacted.redacted;
        text.push_str(&format!(
            "\n_Redaction: {} secret(s) masked in this report by the secret-management engine._\n",
            redacted.count
        ));
        return atomic_write(&dir.join("report.md"), text.as_bytes());
    }
    atomic_write(&dir.join("report.md"), md.as_bytes())
}

// --- tests ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn export_redaction_masks_planted_secrets() {
        // R-10 acceptance: a planted secret in an export's text does not
        // survive redact_export, while ordinary content passes through.
        let planted =
            "tool echoed token sk-ant-oat01-abcdefghijklmnopqrstuvwxyz0123456789 in output";
        let redacted = redact_export(planted.to_string());
        assert!(
            !redacted.contains("sk-ant-oat01-"),
            "planted secret survived export redaction: {redacted}"
        );
        let clean = "{\"tool\":\"httpx\",\"findings\":0}";
        assert_eq!(redact_export(clean.to_string()), clean);
    }

    #[test]
    fn captured_output_truncates_at_utf8_boundaries() {
        let mut text = format!("{}é-end", "a".repeat(256 * 1024 - 1));
        truncate_utf8_bytes(&mut text, 256 * 1024);
        assert_eq!(text, "a".repeat(256 * 1024 - 1));

        let mut text = "é".to_string();
        truncate_utf8_bytes(&mut text, 2);
        assert_eq!(text, "é");
        truncate_utf8_bytes(&mut text, 1);
        assert!(text.is_empty());
    }

    #[test]
    fn scope_allows_only_target_domain_and_subdomains() {
        let policy = workflow_scope("example.com");
        assert!(scope_allows(&policy, "https://example.com/a?b=1"));
        assert!(scope_allows(&policy, "https://api.example.com/x"));
        assert!(scope_allows(&policy, "api.example.com"));
        assert!(!scope_allows(&policy, "https://example.com.evil.com/"));
        assert!(!scope_allows(&policy, "https://notexample.com/"));
        assert!(!scope_allows(&policy, "https://other.org/"));
    }

    #[test]
    fn input_endpoints_extracts_real_targets() {
        assert_eq!(
            input_endpoints(&json!({"url": "https://a.example/x"})),
            vec!["https://a.example/x".to_string()]
        );
        assert_eq!(
            input_endpoints(&json!({"targets": ["https://a.example", "https://b.example"]})).len(),
            2
        );
        assert_eq!(
            input_endpoints(&json!("https://a.example")),
            vec!["https://a.example".to_string()]
        );
        assert!(input_endpoints(&json!({"timeout": 30})).is_empty());
    }

    async fn hydrate(
        tool: &str,
        id: &str,
        params: Value,
        dir: &Path,
        seeds: &Seeds,
    ) -> Result<Vec<Value>> {
        let orchestrator = BugBountyOrchestrator::new("test.example");
        let task = BountyTask {
            id: id.to_string(),
            name: id.to_string(),
            description: String::new(),
            tool: tool.to_string(),
            params,
            phase: BountyPhase::Reconnaissance,
            completed: false,
            result: None,
            dependencies: vec![],
            priority: 1,
            estimated_duration: 60,
            retry_count: 0,
            max_retries: 1,
        };
        let run = WorkflowRun::load(&orchestrator, dir)?;
        build_tool_inputs(&task, &orchestrator, dir, seeds, &run).await
    }

    #[tokio::test]
    async fn dnsx_hydration_gets_the_bare_host_for_a_url_target() {
        // Regression (v1.1.36 Juice Shop benchmark): dnsx was hydrated
        // with the raw target `http://127.0.0.1:3000` — an unresolvable
        // string — and "succeeded" on its version banner. DNS tools get
        // the bare host.
        let dir = tempfile::tempdir().unwrap();
        let orchestrator = BugBountyOrchestrator::new("http://127.0.0.1:3000");
        let task = BountyTask {
            id: "recon_dnsx".to_string(),
            name: "recon_dnsx".to_string(),
            description: String::new(),
            tool: "dnsx".to_string(),
            params: json!({"domain": "http://127.0.0.1:3000"}),
            phase: BountyPhase::Reconnaissance,
            completed: false,
            result: None,
            dependencies: vec![],
            priority: 1,
            estimated_duration: 60,
            retry_count: 0,
            max_retries: 1,
        };
        let run = WorkflowRun::load(&orchestrator, dir.path()).unwrap();
        let seeds = Seeds::default();
        let inputs = build_tool_inputs(&task, &orchestrator, dir.path(), &seeds, &run)
            .await
            .unwrap();
        assert_eq!(inputs.len(), 1);
        assert_eq!(
            inputs[0].get("targets").and_then(|v| v.as_array()).cloned(),
            Some(vec![json!("127.0.0.1")]),
            "dnsx targets must be the bare host, not the URL"
        );
    }

    #[tokio::test]
    async fn workflow_run_records_a_scope_decision_for_the_target() {
        // Spec Phase 2: every target gets a recorded scope decision
        // before testing, and the decision log persists to the run dir.
        let dir = tempfile::tempdir().unwrap();
        let orch = BugBountyOrchestrator::new("owned.example");
        let run = WorkflowRun::load(&orch, dir.path()).unwrap();
        run.flush(dir.path()).unwrap();
        let decisions: serde_json::Value = serde_json::from_slice(
            &std::fs::read(dir.path().join("scope-decisions.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(decisions["records"].as_array().unwrap().len(), 1);
        assert_eq!(
            decisions["records"][0]["target"],
            serde_json::json!("owned.example")
        );
    }

    #[tokio::test]
    async fn scope_summary_for_run_reflects_the_governing_scope() {
        // P-7: the hunt-start confirmation and the status area read the
        // same summary the run actually enforces — target-derived when
        // no program file governs, the program's rules when one does.
        let dir = tempfile::tempdir().unwrap();
        let orch = BugBountyOrchestrator::new("owned.example");
        let summary = scope_summary_for_run(&orch, dir.path()).unwrap();
        assert!(summary.contains("owned.example"), "{summary}");
        assert!(summary.contains("fail-closed"), "{summary}");

        // The run's own summary (status area) agrees with the
        // confirmation string for the same inputs.
        let run = WorkflowRun::load(&orch, dir.path()).unwrap();
        assert_eq!(run.scope_summary(), summary);
    }

    #[tokio::test]
    async fn workflow_run_uses_the_program_scope_when_present() {
        // A program.json in the run dir replaces the permissive default
        // policy: out-of-program assets are excluded before any test.
        let dir = tempfile::tempdir().unwrap();
        let mut program = crate::alphacode_app_core::bugbounty_program::BountyProgram::template(
            crate::alphacode_app_core::bugbounty_program::Platform::HackerOne,
        );
        program.name = "fixture program".into();
        program.scope.in_scope = vec![crate::alphacode_security_core::ScopePattern::Domain(
            "only.example".into(),
        )];
        program.scope.fail_closed = true;
        std::fs::write(
            dir.path().join("program.json"),
            serde_json::to_string(&program).unwrap(),
        )
        .unwrap();
        let orch = BugBountyOrchestrator::new("other.example");
        let run = WorkflowRun::load(&orch, dir.path()).unwrap();
        assert!(run.program.is_some());
        let log = run.decisions_snapshot().expect("decision log");
        assert_eq!(log.records.len(), 1);
        assert_eq!(log.records[0].decision, "denied");
    }

    #[tokio::test]
    async fn workflow_run_fails_loud_on_a_corrupt_persisted_ledger() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("failed-signatures.json"), "{not json").unwrap();
        let orch = BugBountyOrchestrator::new("owned.example");
        assert!(WorkflowRun::load(&orch, dir.path()).is_err());
    }

    fn seeds_with_params_and_urls() -> Seeds {
        Seeds {
            live: vec![
                "https://one.example".to_string(),
                "https://two.example".to_string(),
            ],
            with_params: vec!["https://one.example/page?id=1".to_string()],
            all_urls: vec![
                "https://one.example".to_string(),
                "https://two.example".to_string(),
                "https://one.example/page?id=1".to_string(),
            ],
        }
    }

    #[tokio::test]
    async fn control_verdict_and_gap_survive_resume_and_reach_report() {
        use crate::alphacode_security_core::control_ledger::ControlOutcome;
        let dir = tempfile::tempdir().unwrap();
        let orch = BugBountyOrchestrator::new("owned.example");
        orch.initialize().await.unwrap();
        orch.classify_control(
            "owned.example",
            "two_account_idor_a_to_b",
            ControlOutcome::Invalid,
            "revoked fixture",
        )
        .await;
        orch.classify_control(
            "owned.example",
            "admin_action_authorization",
            ControlOutcome::Invalid,
            "session expired",
        )
        .await;
        assert_eq!(orch.control_ledger.read().await.invalid().len(), 2);
        save_state(&orch, dir.path()).await.unwrap();
        let revived = BugBountyOrchestrator::new("owned.example");
        let loaded = load_state(&revived, dir.path()).await.unwrap();
        assert!(loaded, "saved state must load");
        assert_eq!(revived.control_ledger.read().await.invalid().len(), 2);
        let run = WorkflowRun::load(&revived, dir.path()).unwrap();
        write_report(&revived, dir.path(), &[], &[], &run)
            .await
            .unwrap();
        let gaps = std::fs::read_to_string(dir.path().join("gaps.md")).unwrap();
        assert!(gaps.contains("two_account_idor_a_to_b"));
        assert!(gaps.contains("admin_action_authorization"));
        assert!(gaps.contains("invalid"));
        let report = std::fs::read_to_string(dir.path().join("report.md")).unwrap();
        assert!(report.contains("Planned security coverage"));
        assert!(report.contains("gaps.md"));
        assert!(report.contains("admin_action_authorization"));
    }

    /// An interrupted journal resolves to a deferred input, never a
    /// replay: the in-flight flag clears, the input lands in the
    /// deferred set, the audit file on disk is resolved too, and a
    /// second reconcile finds nothing left to do.
    #[tokio::test]
    async fn reconcile_resume_defers_indeterminate_inputs_without_replay() {
        let dir = tempfile::tempdir().unwrap();
        let orch = BugBountyOrchestrator::new("example.com");
        let attempt = TaskCoverage {
            target: "example.com".to_string(),
            task_id: "scan_idor".to_string(),
            tool: "httpx".to_string(),
            resolved_tool: None,
            inputs_planned: 3,
            inputs_attempted: 2,
            successful_calls: 1,
            in_flight_input_index: Some(1),
            failed_input_indices: Vec::new(),
            deferred_input_indices: Vec::new(),
            omitted_observation_lines: 0,
            aggregate_output_truncated: false,
            stop_reason: "execution interrupted before completion".to_string(),
            input_manifest: "coverage/abc123.inputs.json".to_string(),
            raw_artifacts: Vec::new(),
            actor: None,
            input_endpoints: Vec::new(),
            finished_at: None,
        };
        std::fs::create_dir_all(dir.path().join("coverage")).unwrap();
        atomic_write(
            &dir.path().join("coverage/abc123.json"),
            &serde_json::to_vec_pretty(&attempt).unwrap(),
        )
        .unwrap();
        orch.record_attempt(attempt).await;
        let resolved = reconcile_resume(&orch, dir.path()).await.unwrap();
        assert_eq!(resolved, vec!["scan_idor".to_string()]);
        {
            let attempts = orch.execution_coverage.read().await;
            let attempt = &attempts[0];
            assert_eq!(attempt.in_flight_input_index, None);
            assert_eq!(attempt.deferred_input_indices, vec![1]);
            assert!(attempt.stop_reason.contains("indeterminate"));
        }
        let on_disk: TaskCoverage = serde_json::from_slice(
            &std::fs::read(dir.path().join("coverage/abc123.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(on_disk.in_flight_input_index, None);
        assert_eq!(on_disk.deferred_input_indices, vec![1]);
        let resolved_again = reconcile_resume(&orch, dir.path()).await.unwrap();
        assert!(resolved_again.is_empty());
    }

    #[tokio::test]
    async fn dnsx_receives_targets_not_domain() {
        let inputs = hydrate(
            "dnsx",
            "recon_dnsx",
            json!({"domain": "test.example"}),
            &std::env::temp_dir(),
            &Seeds::default(),
        )
        .await
        .expect("hydrate");
        assert_eq!(inputs.len(), 1);
        assert!(inputs[0]["targets"].is_array(), "dnsx wants `targets`");
        assert!(
            inputs[0].get("domain").is_none(),
            "`domain` must not leak through"
        );
    }

    #[tokio::test]
    async fn katana_is_fanned_out_over_single_urls() {
        let inputs = hydrate(
            "katana",
            "surface_katana",
            json!({"url": [], "depth": 3, "js_crawl": true}),
            &std::env::temp_dir(),
            &seeds_with_params_and_urls(),
        )
        .await
        .expect("hydrate");
        assert!(inputs.len() >= 2, "one input per seed");
        for input in &inputs {
            assert!(input["url"].is_string(), "katana receives one url: {input}");
            assert!(input.get("js_crawl").is_none(), "unsupported field dropped");
        }
    }

    #[tokio::test]
    async fn ffuf_gets_a_materialised_wordlist() {
        let dir = std::env::temp_dir().join("alphacode-hydrate-test");
        std::fs::create_dir_all(&dir).unwrap();
        let inputs = hydrate(
            "ffuf",
            "surface_ffuf_params",
            json!({"url": [], "matcher": {"status": [200]}}),
            &dir,
            &seeds_with_params_and_urls(),
        )
        .await
        .expect("hydrate");
        assert!(!inputs.is_empty());
        let wordlist = inputs[0]["wordlist"].as_str().expect("wordlist path");
        assert!(Path::new(wordlist).exists(), "wordlist materialised");
        assert!(
            inputs[0]["url"].as_str().unwrap().contains("FUZZ"),
            "FUZZ placeholder present"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn sqlmap_targets_parameterised_urls_with_a_low_cap() {
        let inputs = hydrate(
            "sqlmap",
            "exploit_sqlmap",
            json!({"url": [], "batch": true, "level": 2, "risk": 2}),
            &std::env::temp_dir(),
            &seeds_with_params_and_urls(),
        )
        .await
        .expect("hydrate");
        // Only the parameterized URL in the fixture qualifies for level 2.
        assert_eq!(inputs.len(), 1, "one parameterized url");
        assert_eq!(
            inputs[0]["url"].as_str().unwrap(),
            "https://one.example/page?id=1"
        );
        assert_eq!(inputs[0]["batch"], json!(true));
    }

    #[tokio::test]
    async fn status_code_bool_is_translated_into_a_list() {
        let inputs = hydrate(
            "httpx",
            "surface_httpx",
            json!({"targets": [], "title": true, "tech_detect": true, "status_codes": true}),
            &std::env::temp_dir(),
            &Seeds {
                live: vec!["https://one.example".to_string()],
                with_params: vec![],
                all_urls: vec!["https://one.example".to_string()],
            },
        )
        .await
        .expect("hydrate");
        let codes = inputs[0]["status_codes"].as_str().expect("string");
        assert!(!codes.is_empty());
        // httpx seeds from the discovered subdomain root *and* the known live
        // hosts — here the target root plus the one fixture URL.
        let targets = inputs[0]["targets"].as_array().expect("targets list");
        assert_eq!(targets.len(), 2, "target root + live host");
        assert!(
            targets.contains(&json!("https://one.example")),
            "live host present"
        );
    }

    #[tokio::test]
    async fn state_round_trip_preserves_accumulators() {
        let dir = std::env::temp_dir().join(format!("alphacode-state-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let orch = BugBountyOrchestrator::new("rt.example");
        orch.initialize().await.unwrap();
        orch.complete_task(
            "recon_subfinder",
            "alpha.rt.example\nbeta.rt.example".to_string(),
        )
        .await
        .unwrap();
        save_state(&orch, &dir).await.unwrap();

        let revived = BugBountyOrchestrator::new("rt.example");
        assert!(load_state(&revived, &dir).await.unwrap(), "restored");
        assert_eq!(revived.subdomains.read().await.len(), 2);
        let completed = revived.get_completed_tasks().await;
        assert!(completed.iter().any(|t| t.id == "recon_subfinder"));

        // Cross-target restore is refused rather than merged silently.
        let wrong = BugBountyOrchestrator::new("other.example");
        assert!(load_state(&wrong, &dir).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn corrupt_state_is_quarantined_and_resume_fails_loudly() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(STATE_FILE), "{not json").unwrap();
        let orch = BugBountyOrchestrator::new("lab.example");
        let error = load_state(&orch, dir.path())
            .await
            .expect_err("corrupt state must not load or silently restart");
        let message = error.to_string();
        assert!(message.contains("corrupt"), "{message}");
        assert!(message.contains("quarantined"), "{message}");
        assert!(message.contains("NOT silently restarted"), "{message}");
        // The corrupt bytes are preserved aside, and state.json is
        // gone so the next --resume cannot hit the same parse error.
        assert!(!dir.path().join(STATE_FILE).exists());
        let quarantined: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("state.json.corrupt-"))
            .collect();
        assert_eq!(quarantined.len(), 1, "{quarantined:?}");
        // A second load now sees no state (fresh), not the same error.
        assert!(!load_state(&orch, dir.path()).await.unwrap());
    }

    #[tokio::test]
    async fn clean_url_line_strips_httpx_decoration() {
        assert_eq!(
            clean_url_line("https://host.example [200] [Some Title]"),
            Some("https://host.example".to_string())
        );
        assert_eq!(clean_url_line("[INF] starting"), None);
        assert_eq!(clean_url_line(""), None);
    }
    #[tokio::test]
    async fn investigation_state_round_trips_and_legacy_snapshots_default() {
        let dir = tempfile::tempdir().unwrap();
        let original = BugBountyOrchestrator::new("lab.example");
        original
            .ingest_tool_output("katana", "https://lab.example/api/object")
            .await;
        original
            .ingest_tool_output(
                "nuclei",
                "[medium] [template] https://lab.example/api/object vulnerability",
            )
            .await;
        assert_eq!(original.intelligence.read().await.leads().len(), 1);
        save_state(&original, dir.path()).await.unwrap();
        let restored = BugBountyOrchestrator::new("lab.example");
        assert!(load_state(&restored, dir.path()).await.unwrap());
        assert_eq!(restored.intelligence.read().await.leads().len(), 1);
        assert_eq!(restored.verified_finding_count().await, 0);
        let snapshot_path = dir.path().join(STATE_FILE);
        let mut legacy: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&snapshot_path).unwrap()).unwrap();
        legacy.as_object_mut().unwrap().remove("intelligence");
        std::fs::write(&snapshot_path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let legacy_runtime = BugBountyOrchestrator::new("lab.example");
        assert!(load_state(&legacy_runtime, dir.path()).await.unwrap());
        assert!(legacy_runtime.intelligence.read().await.leads().is_empty());
    }
}
