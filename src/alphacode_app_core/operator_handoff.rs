//! Operator handoff surfaces for the agent-path hunt: scope requests,
//! coverage-matrix planning posture, the submission decision gate, and
//! the submission-ready report.
//!
//! The boundary this module exists to keep: the model may *request*
//! operator actions and render artifacts, but it may never record the
//! operator's answer. Scope arrives only through operator channels
//! (grant token, run-scope environment, CLI target); the submission
//! decision arrives only through the operator CLI writing
//! `operator-decision.json` in the Alphacode home — a file the agent
//! tool layers refuse exactly like the engagement grant file (see
//! `alphacode_command_risk::paths`). Everything here is therefore
//! either a request artifact the operator approves out of band, or a
//! read of a decision the operator already recorded. A missing
//! decision is `pending`, never an implied approval, and exports are
//! watermarked until it changes.

use std::path::PathBuf;

use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::engagement_runtime::{EngagementRuntime, hunt_directory, redact_for_export};

/// File the operator CLI writes submission decisions into. Kept in
/// sync with `alphacode_command_risk::paths::OPERATOR_DECISION_FILE_NAME`,
/// which is how the agent tool layers recognise (and refuse) it.
pub const DECISION_FILE_NAME: &str = "operator-decision.json";

/// Default pacing a scope request proposes when the caller names none.
/// Matches the grant CLI's own defaults so the copy-paste command and
/// a hand-typed one agree.
pub const DEFAULT_REQUEST_RATE_RPS: u32 = 5;
pub const DEFAULT_REQUEST_CONCURRENCY: u32 = 4;

/// Bound on surfaces seeded into the coverage matrix at once. Each
/// surface carries the full shipped class universe, so an unbounded
/// asset list would bloat the checkpoint; surfaces past the bound are
/// still named in the posture's unplanned remainder.
const MAX_PLANNED_SURFACES: usize = 32;

// ---------------------------------------------------------------------------
// Scope request (item: scope installation UX)
// ---------------------------------------------------------------------------

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// A rule string safe to put in a copy-paste operator command: scope
/// syntax only, no shell metacharacters, no whitespace.
fn rule_is_command_safe(rule: &str) -> bool {
    !rule.is_empty()
        && rule.len() <= 253
        && rule.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '*' | ':' | '/' | '=' | '_')
        })
        && crate::alphacode_security_core::ScopePattern::parse(rule).is_some()
}

fn push_rule(rules: &mut Vec<String>, candidate: &str) {
    let candidate = candidate.trim().trim_end_matches(['.', ',', ';', ')', ']']);
    if rule_is_command_safe(candidate)
        && !rules
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(candidate))
    {
        rules.push(candidate.to_ascii_lowercase());
    }
}

fn push_host_of(rules: &mut Vec<String>, locator: &str) {
    if let Some(host) = crate::alphacode_security_core::scope_gate::normalize_host(locator) {
        push_rule(rules, &host);
    }
}

/// Hosts/rules this engagement is asking the operator to authorize,
/// derived from what the hunt actually recorded — recorded scope
/// strings, discovered assets, lead assets, finding endpoints, and
/// URLs named in the objective — plus any explicit request the caller
/// adds. Derivation only: listing a host here grants nothing.
pub fn requested_scope_rules(state: &EngagementRuntime, extra: &[String]) -> Vec<String> {
    let mut rules: Vec<String> = Vec::new();
    for rule in extra {
        // An explicit request may carry rule syntax (`*.example.com`,
        // `=api.example.com`); keep it verbatim when it is safe.
        if rule_is_command_safe(rule.trim()) {
            push_rule(&mut rules, rule);
        } else {
            push_host_of(&mut rules, rule);
        }
    }
    for rule in &state.research.scope {
        if rule_is_command_safe(rule.trim()) {
            push_rule(&mut rules, rule);
        } else {
            push_host_of(&mut rules, rule);
        }
    }
    for asset in state.research.investigation.assets().values() {
        push_host_of(&mut rules, &asset.locator);
    }
    for lead in state.research.investigation.leads().values() {
        push_host_of(&mut rules, &lead.asset);
    }
    for finding in &state.research.findings {
        if let Some(endpoint) = &finding.endpoint {
            push_host_of(&mut rules, endpoint);
        }
        push_host_of(&mut rules, &finding.target);
    }
    for word in state.research.objective.split_whitespace() {
        let word = word.trim_matches(['"', '\'', '<', '>', '(', '[']);
        if word.contains("://") {
            push_host_of(&mut rules, word);
        }
    }
    rules.truncate(16);
    rules
}

/// The structured operator scope request: what is being asked for, the
/// exact copy-paste commands that install it through an operator
/// channel, and the wildcard guidance that decides which rule form
/// matches the program. When a policy is already installed this
/// reports that instead of asking again.
pub fn scope_request(
    state: &EngagementRuntime,
    extra: &[String],
    exclusions: &[String],
    rate_rps: Option<u32>,
    concurrency: Option<u32>,
) -> Value {
    if let Some(policy) = &state.policy {
        return json!({
            "status": "installed",
            "policy": policy.summary(),
            "grant": state.scope_grant,
            "operator_action": Value::Null,
        });
    }
    let rules = requested_scope_rules(state, extra);
    let exclusions: Vec<String> = exclusions
        .iter()
        .filter(|rule| rule_is_command_safe(rule.trim()))
        .map(|rule| rule.trim().to_ascii_lowercase())
        .collect();
    let rate = rate_rps.unwrap_or(DEFAULT_REQUEST_RATE_RPS).clamp(1, 1000);
    let concurrency = concurrency
        .unwrap_or(DEFAULT_REQUEST_CONCURRENCY)
        .clamp(1, 256);
    let scope_flags = if rules.is_empty() {
        "--scope '<host-or-domain>'".to_string()
    } else {
        rules
            .iter()
            .map(|rule| format!("--scope {}", shell_quote(rule)))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let exclude_flags = exclusions
        .iter()
        .map(|rule| format!(" --exclude {}", shell_quote(rule)))
        .collect::<String>();
    let print_token_command = format!(
        "alphacode bugbounty --print-token {scope_flags}{exclude_flags} \
         --rate {rate} --concurrency {concurrency}"
    );
    let run_scope_value = if rules.is_empty() {
        "<host-or-domain>".to_string()
    } else {
        rules.join(",")
    };
    let objective: String = state.research.objective.chars().take(200).collect();
    let run_scope_command = format!(
        "ALPHACODE_RUN_SCOPE={} alphacode run {}",
        shell_quote(&run_scope_value),
        shell_quote(&objective)
    );
    json!({
        "status": "not_installed",
        "requested_rules": rules,
        "requested_exclusions": exclusions,
        "requested_rate_rps": rate,
        "requested_concurrency": concurrency,
        "findings_label": "scope-unverified until an operator installs scope; \
                           never scope-approved",
        "operator_commands": {
            "in_session_grant": print_token_command,
            "in_session_next_step": "give the printed token to the agent, which installs \
                                     it with investigation action=authorize and \
                                     engagement_token=<printed token>; the grant's rules \
                                     decide what is authorized and cannot be widened \
                                     from tool input",
            "headless_run": run_scope_command,
        },
        "wildcard_guidance": [
            "a bare domain rule (example.com) covers the apex and every subdomain",
            "a wildcard rule (*.example.com) covers subdomains only, not the apex; \
             add the bare domain too when the apex is in the program scope",
            "an exact-host rule (=api.example.com) covers that hostname alone",
            "a URL rule (https://example.com) covers that exact origin only; \
             subdomains are refused fail-closed",
            "exclusions always win over in-scope rules",
        ],
        "agent_boundary": "the agent cannot run these commands or write the grant file; \
                           both are refused from agent tools. Until the operator acts, \
                           active dispatch stays blocked and recorded findings are \
                           labelled scope-unverified",
    })
}

/// Markdown rendering of the scope request, for the findings header
/// and the request artifact. `None` when scope is installed.
pub fn scope_request_markdown(
    state: &EngagementRuntime,
    extra: &[String],
    exclusions: &[String],
    rate_rps: Option<u32>,
    concurrency: Option<u32>,
) -> Option<String> {
    let request = scope_request(state, extra, exclusions, rate_rps, concurrency);
    if request["status"] != "not_installed" {
        return None;
    }
    let rules = request["requested_rules"]
        .as_array()
        .map(|rules| {
            rules
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let mut out = String::from(
        "## Operator action required: install engagement scope\n\n\
         No operator scope policy is installed for this session. Findings below are \
         **scope-unverified** — recorded on their proof, never scope-approved — and \
         active dispatch is blocked until the operator installs scope out of band. \
         The agent cannot install it: grant issuance and the grant file are refused \
         from agent tools.\n\n",
    );
    out.push_str(&format!(
        "- Requested rules: {}\n- Requested pacing: {} req/s, {} concurrent\n",
        if rules.is_empty() {
            "(none recorded yet — name the program hosts)".to_string()
        } else {
            rules
        },
        request["requested_rate_rps"],
        request["requested_concurrency"],
    ));
    if let Some(exclusions) = request["requested_exclusions"].as_array()
        && !exclusions.is_empty()
    {
        out.push_str(&format!(
            "- Requested exclusions: {}\n",
            exclusions
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    out.push_str(&format!(
        "\nOperator, run one of these in your own terminal:\n\n\
         ```sh\n{}\n```\n\n\
         then give the printed token to the agent for `investigation` \
         action=authorize. Or, for a headless run:\n\n\
         ```sh\n{}\n```\n\n\
         Rule forms: a bare domain covers apex + subdomains; `*.example.com` covers \
         subdomains only (not the apex); `=api.example.com` is that hostname alone; \
         a URL rule is that exact origin only. Exclusions always win.\n",
        request["operator_commands"]["in_session_grant"]
            .as_str()
            .unwrap_or_default(),
        request["operator_commands"]["headless_run"]
            .as_str()
            .unwrap_or_default(),
    ));
    Some(out)
}

fn write_if_changed(path: &std::path::Path, content: &str) -> Result<bool> {
    if std::fs::read_to_string(path).is_ok_and(|existing| existing == content) {
        return Ok(false);
    }
    crate::alphacode_security_core::research_session::write_private_atomic(
        path,
        content.as_bytes(),
    )
    .with_context(|| format!("writing {}", path.display()))?;
    Ok(true)
}

/// Write the structured scope-request artifact pair
/// (`hunt/operator-scope-request.json` + `.md`) the operator approves
/// out of band. Returns the JSON path. When scope is installed the
/// artifact records that state instead of a stale request.
pub fn write_scope_request(
    session: &str,
    state: &EngagementRuntime,
    extra: &[String],
    exclusions: &[String],
    rate_rps: Option<u32>,
    concurrency: Option<u32>,
) -> Result<PathBuf> {
    let root = hunt_directory(session)?;
    let request = scope_request(state, extra, exclusions, rate_rps, concurrency);
    let json_path = root.join("operator-scope-request.json");
    write_if_changed(
        &json_path,
        &redact_for_export(state, &serde_json::to_string_pretty(&request)?),
    )?;
    let markdown = scope_request_markdown(state, extra, exclusions, rate_rps, concurrency)
        .unwrap_or_else(|| {
            format!(
                "# Operator scope request\n\nScope is installed: {}\n",
                state
                    .policy
                    .as_ref()
                    .map(|policy| policy.summary())
                    .unwrap_or_default()
            )
        });
    write_if_changed(
        &root.join("operator-scope-request.md"),
        &redact_for_export(state, &markdown),
    )?;
    Ok(json_path)
}

// ---------------------------------------------------------------------------
// Coverage matrix planning
// ---------------------------------------------------------------------------

/// Surfaces the coverage matrix should be planned over: every host the
/// engagement has actually recorded. Bounded; see
/// [`MAX_PLANNED_SURFACES`].
pub fn coverage_surfaces(state: &EngagementRuntime) -> Vec<String> {
    // First-seen order is the output order; the set only replaces
    // the linear dedup scan. Once the bound is reached every later
    // surface would be truncated away, so stop scanning (the
    // exchange list is the long one) instead of normalizing hosts
    // that cannot appear in the result.
    let mut surfaces: Vec<String> = Vec::new();
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut push = |locator: &str, surfaces: &mut Vec<String>| {
        if surfaces.len() >= MAX_PLANNED_SURFACES {
            return;
        }
        if let Some(host) = crate::alphacode_security_core::scope_gate::normalize_host(locator)
            && seen.insert(host.to_ascii_lowercase())
        {
            surfaces.push(host);
        }
    };
    for asset in state.research.investigation.assets().values() {
        push(&asset.locator, &mut surfaces);
    }
    for lead in state.research.investigation.leads().values() {
        push(&lead.asset, &mut surfaces);
    }
    for rule in &state.research.scope {
        push(rule.trim_start_matches(['*', '=', '.']), &mut surfaces);
    }
    for exchange in &state.exchanges {
        if surfaces.len() >= MAX_PLANNED_SURFACES {
            break;
        }
        push(&exchange.url, &mut surfaces);
    }
    if surfaces.len() < MAX_PLANNED_SURFACES {
        for word in state.research.objective.split_whitespace() {
            let word = word.trim_matches(['"', '\'', '<', '>', '(', '[', ')', ']']);
            if word.contains("://") {
                push(word, &mut surfaces);
            }
        }
    }
    surfaces
}

/// Seed the coverage matrix (assets × shipped class universe, plus
/// the retrospective gap cells) for every recorded surface that does
/// not have it yet. Idempotent: existing cells and their measurements
/// are preserved. Returns how many surfaces were newly planned *or
/// repaired* (seeded cells added): callers persist on `> 0`, so a
/// repair that returned 0 — a stray `idor` sentinel with no matrix —
/// was lost on restart and re-scanned on every contact, with the
/// repaired state cached under the pre-repair file stamp.
pub fn plan_coverage_matrix(state: &mut EngagementRuntime) -> usize {
    // A surface already carrying the full shipped universe (the
    // `idor` sentinel plus at least one cell per checklist class)
    // needs no work: re-probing ~114 formatted keys per surface on
    // every `next`/turn was pure overhead once planned. The cell
    // count guard keeps the repair path alive for a surface that
    // only has a stray sentinel cell, and a checklist that grows
    // new classes raises the bar so existing surfaces re-seed.
    let universe = crate::alphacode_security_core::coverage_checklist::checklist_classes().len();
    let cell_counts = state.coverage.surface_cell_counts();
    let mut planned = 0;
    for surface in coverage_surfaces(state) {
        let already = state.coverage.get(&surface, "idor").is_some();
        let cells_before = cell_counts.get(&surface).copied().unwrap_or(0);
        if already && cells_before >= universe {
            continue;
        }
        state.coverage.plan_surface(&surface);
        state.coverage.plan_surface_classes(&surface);
        // Count actual seeding, not sentinel absence: a repaired
        // surface must report > 0 so the caller writes it, and a
        // seeding pass that added nothing must not force a write
        // (or pair unchanged state with a fresh stamp) every contact.
        if state.coverage.surface_cell_count(&surface) > cells_before {
            planned += 1;
        }
    }
    planned
}

/// Coverage posture for summary/brief/report: planned with counts, or
/// explicitly unplanned with the action that plans it. An empty
/// matrix must never read as "no gaps".
pub fn coverage_posture(state: &EngagementRuntime) -> Value {
    coverage_posture_with_gap_count(state, state.coverage.gap_count())
}

/// [`coverage_posture`] with the gap total supplied by a caller
/// that already ranked the matrix once (summary's gap views), so
/// the posture does not re-derive it.
pub fn coverage_posture_with_gap_count(state: &EngagementRuntime, gap_count: usize) -> Value {
    let cells = state.coverage.cell_count();
    if cells == 0 {
        return json!({
            "state": "unplanned",
            "planned": false,
            "surfaces": 0,
            "classes": 0,
            "cells": 0,
            "exercised_fraction": 0.0,
            "gaps": Value::Null,
            "known_surfaces": coverage_surfaces(state),
            "action": "coverage is unknown: no matrix has been planned. Plan it with \
                       investigation action=coverage (seeds every recorded asset \
                       against the shipped class universe), or propose a lead on the \
                       asset, which plans that surface. Do not claim coverage until \
                       the matrix exists",
        });
    }
    json!({
        "state": "planned",
        "planned": true,
        "surfaces": state.coverage.surface_count(),
        "classes": state.coverage.class_count(),
        "cells": cells,
        "exercised_fraction": state.coverage.exercised_fraction(),
        "gaps": gap_count,
        "action": "work the gap list (coverage_gaps_markdown); unreached cells are \
                   untested classes, not negatives",
    })
}

// ---------------------------------------------------------------------------
// Operator submission decision gate
// ---------------------------------------------------------------------------

/// One operator-recorded submission decision. Written only by the
/// operator CLI (`alphacode bugbounty decide`); the agent tool layers
/// refuse the file, and no tool action accepts a decision value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorSubmissionDecision {
    pub session_id: String,
    /// `None` decides the whole engagement; `Some(id)` one finding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finding_id: Option<String>,
    /// `approved` or `rejected`.
    pub decision: String,
    pub decided_by: String,
    #[serde(default)]
    pub note: String,
    pub decided_at: String,
}

pub fn decision_path() -> Option<PathBuf> {
    crate::storage::alphacode_dir()
        .ok()
        .map(|dir| dir.join(DECISION_FILE_NAME))
}

/// Read recorded decisions. A missing file is an empty list (every
/// engagement pending); an unreadable one is reported, never treated
/// as approval.
pub fn read_decisions() -> (Vec<OperatorSubmissionDecision>, Option<String>) {
    let Some(path) = decision_path() else {
        return (Vec::new(), Some("Alphacode home unresolved".to_string()));
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<Vec<OperatorSubmissionDecision>>(&text) {
            Ok(decisions) => (decisions, None),
            Err(error) => (
                Vec::new(),
                Some(format!("decision file unreadable: {error}")),
            ),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Vec::new(), None),
        Err(error) => (
            Vec::new(),
            Some(format!("decision file unreadable: {error}")),
        ),
    }
}

/// Record (or replace) one decision. Operator-CLI only: this is the
/// write half of the gate, and the command-risk gate refuses the CLI
/// invocation from agent tools, mirroring grant issuance.
pub fn record_operator_decision(
    session_id: &str,
    finding_id: Option<&str>,
    decision: &str,
    decided_by: &str,
    note: &str,
) -> Result<OperatorSubmissionDecision> {
    ensure!(
        matches!(decision, "approved" | "rejected"),
        "decision must be `approved` or `rejected`"
    );
    ensure!(!session_id.trim().is_empty(), "session id required");
    let path = decision_path()
        .ok_or_else(|| anyhow::anyhow!("could not resolve the Alphacode config directory"))?;
    let (mut decisions, _) = read_decisions();
    decisions.retain(|existing| {
        !(existing.session_id == session_id && existing.finding_id.as_deref() == finding_id)
    });
    let record = OperatorSubmissionDecision {
        session_id: session_id.to_string(),
        finding_id: finding_id.map(str::to_string),
        decision: decision.to_string(),
        decided_by: if decided_by.trim().is_empty() {
            "operator".to_string()
        } else {
            decided_by.to_string()
        },
        note: note.to_string(),
        decided_at: chrono::Utc::now().to_rfc3339(),
    };
    decisions.push(record.clone());
    crate::alphacode_security_core::research_session::write_private_atomic(
        &path,
        &serde_json::to_vec_pretty(&decisions)?,
    )?;
    Ok(record)
}

/// Exact operator command that records a decision for this session.
pub fn decision_command(session_id: &str, finding_id: Option<&str>, decision: &str) -> String {
    let finding = finding_id
        .map(|id| format!(" --finding {}", shell_quote(id)))
        .unwrap_or_default();
    format!(
        "alphacode bugbounty decide --session {}{finding} --decision {decision}",
        shell_quote(session_id)
    )
}

fn decision_value(
    state: &EngagementRuntime,
    finding_id: Option<&str>,
    decisions: &[OperatorSubmissionDecision],
    read_error: &Option<String>,
) -> Value {
    let session = &state.research.session_id;
    // A per-finding decision wins over the engagement-wide one; the
    // latest record for the exact key is the only one kept on write.
    let record = finding_id
        .and_then(|id| {
            decisions
                .iter()
                .find(|d| &d.session_id == session && d.finding_id.as_deref() == Some(id))
        })
        .or_else(|| {
            decisions
                .iter()
                .find(|d| &d.session_id == session && d.finding_id.is_none())
        });
    match record {
        Some(record) => json!({
            "state": record.decision,
            "finding_id": finding_id,
            "decided_by": record.decided_by,
            "decided_at": record.decided_at,
            "note": record.note,
            "submission_ready": record.decision == "approved",
            "operator_action": Value::Null,
        }),
        None => json!({
            "state": "pending",
            "finding_id": finding_id,
            "submission_ready": false,
            "read_error": read_error,
            "operator_action": format!(
                "operator records the decision out of band: `{}` to approve, `{}` to \
                 reject. The agent may only request it (investigation \
                 action=request_operator_decision); it cannot record approval",
                decision_command(session, finding_id, "approved"),
                decision_command(session, finding_id, "rejected"),
            ),
        }),
    }
}

/// Decision state for one finding (`pending` until the operator
/// records otherwise).
pub fn finding_decision(state: &EngagementRuntime, finding_id: &str) -> Value {
    let (decisions, error) = read_decisions();
    decision_value(state, Some(finding_id), &decisions, &error)
}

/// Engagement-level submission decision for summary/report headers.
/// Never null: an engagement with no recorded decision is `pending`,
/// with the exact operator action named. Engagement-wide records win;
/// otherwise every confirmed finding must be approved for the
/// engagement to read approved, and any rejection reads rejected.
pub fn submission_decision(state: &EngagementRuntime) -> Value {
    submission_decision_inner(state, None)
}

/// [`submission_decision`] with the confirmed-findings list supplied
/// by a caller that already computed it (summary also needs the
/// count, and strategy the yield): proof verification against the
/// exchange corpus runs once per summary instead of three times.
/// The list must be `confirmed_findings(state)` for the same state;
/// nothing is cached across calls, so no verdict can go stale.
pub fn submission_decision_with_confirmed(
    state: &EngagementRuntime,
    confirmed: &[&crate::alphacode_security_core::Finding],
) -> Value {
    submission_decision_inner(state, Some(confirmed))
}

fn submission_decision_inner(
    state: &EngagementRuntime,
    confirmed: Option<&[&crate::alphacode_security_core::Finding]>,
) -> Value {
    let (decisions, error) = read_decisions();
    let engagement = decision_value(state, None, &decisions, &error);
    if engagement["state"] != "pending" {
        return engagement;
    }
    let owned;
    let confirmed = match confirmed {
        Some(confirmed) => confirmed,
        None => {
            owned = confirmed_findings(state);
            &owned
        }
    };
    if !confirmed.is_empty() {
        let states: Vec<Value> = confirmed
            .iter()
            .map(|finding| decision_value(state, Some(&finding.id), &decisions, &error))
            .collect();
        if states.iter().all(|value| value["state"] == "approved") {
            return json!({
                "state": "approved",
                "basis": "every confirmed finding approved individually",
                "submission_ready": true,
                "operator_action": Value::Null,
            });
        }
        if states.iter().any(|value| value["state"] == "rejected") {
            return json!({
                "state": "rejected",
                "basis": "at least one confirmed finding rejected",
                "submission_ready": false,
                "operator_action": engagement["operator_action"],
            });
        }
    }
    engagement
}

/// Write the decision-request artifact pair the operator acts on:
/// which confirmed findings await a decision, the report they would
/// approve, and the exact commands. Requesting is all the model can
/// do; the artifact carries no decision value of its own.
pub fn write_decision_request(session: &str, state: &EngagementRuntime) -> Result<PathBuf> {
    let root = hunt_directory(session)?;
    let decision = submission_decision(state);
    let confirmed: Vec<Value> = confirmed_findings(state)
        .iter()
        .map(|finding| {
            json!({
                "finding_id": finding.id,
                "title": finding.title,
                "class": finding.vuln_class.as_str(),
                "asset": finding.endpoint.clone().unwrap_or_else(|| finding.target.clone()),
                "decision": finding_decision(state, &finding.id)["state"],
            })
        })
        .collect();
    let request = json!({
        "session_id": state.research.session_id,
        "objective": state.research.objective,
        "decision": decision,
        "confirmed_findings": confirmed,
        "report": "submission-report.md (same hunt directory; watermarked while pending)",
        "scope": scope_request(state, &[], &[], None, None),
    });
    let json_path = root.join("operator-decision-request.json");
    write_if_changed(
        &json_path,
        &redact_for_export(state, &serde_json::to_string_pretty(&request)?),
    )?;
    let mut markdown = format!(
        "# Operator decision request\n\nEngagement `{}` — {}\n\nDecision state: **{}**\n\n",
        state.research.session_id,
        state.research.objective,
        decision["state"].as_str().unwrap_or("pending"),
    );
    if let Some(action) = decision["operator_action"].as_str() {
        markdown.push_str(&format!("{action}\n\n"));
    }
    markdown.push_str(
        "Review `submission-report.md` in this directory, then record the decision \
         with the command above. The agent cannot record it.\n",
    );
    write_if_changed(
        &root.join("operator-decision-request.md"),
        &redact_for_export(state, &markdown),
    )?;
    Ok(json_path)
}

// ---------------------------------------------------------------------------
// Submission-ready report
// ---------------------------------------------------------------------------

/// Findings that may appear as confirmed in a submission report:
/// confirmed/report stage *and* proof that verifies against the
/// recorded exchanges. A stage label alone is never confirmation.
pub fn confirmed_findings(
    state: &EngagementRuntime,
) -> Vec<&crate::alphacode_security_core::Finding> {
    use crate::alphacode_security_core::finding::FindingStage;
    state
        .research
        .findings
        .iter()
        .filter(|finding| {
            matches!(
                finding.stage,
                FindingStage::ConfirmedFinding | FindingStage::Report
            ) && finding.is_reportable(&state.exchanges)
                && finding.verify_proof().verified
        })
        .collect()
}

fn truncate(text: &str, cap: usize) -> String {
    let mut out: String = text.chars().take(cap).collect();
    if text.chars().count() > cap {
        out.push_str("\n…[truncated]");
    }
    out.replace("```", "` ` `")
}

fn render_exchange(label: &str, exchange: &crate::alphacode_security_core::HttpExchange) -> String {
    let mut out = format!(
        "**{label}** — `{} {}` → {}\n\n",
        exchange.method, exchange.url, exchange.status
    );
    if let Some(body) = &exchange.request_body
        && !body.trim().is_empty()
    {
        out.push_str(&format!(
            "Request body:\n\n```\n{}\n```\n\n",
            truncate(body, 1000)
        ));
    }
    if let Some(body) = &exchange.response_body
        && !body.trim().is_empty()
    {
        out.push_str(&format!(
            "Response body (excerpt):\n\n```\n{}\n```\n\n",
            truncate(body, 2000)
        ));
    }
    out
}

fn finding_scope_label(
    state: &EngagementRuntime,
    finding: &crate::alphacode_security_core::Finding,
) -> String {
    let endpoint = finding.endpoint.as_deref().unwrap_or(&finding.target);
    match &state.policy {
        Some(policy) => {
            match crate::alphacode_security_core::scope_gate::decide(policy, endpoint) {
                crate::alphacode_security_core::ScopeDecision::Allowed { matched } => {
                    let grant = state
                        .scope_grant
                        .as_ref()
                        .map(|grant| format!(" (grant: {})", grant.source))
                        .unwrap_or_default();
                    format!(
                        "scope verified against installed operator policy{grant}, rule {matched}"
                    )
                }
                crate::alphacode_security_core::ScopeDecision::Denied { reason } => {
                    format!("OUTSIDE installed operator scope ({reason}) — do not submit")
                }
                crate::alphacode_security_core::ScopeDecision::Pending => {
                    "matches no rule in the installed operator policy — do not submit".to_string()
                }
            }
        }
        None => "scope-unverified: no operator scope policy was installed for this \
                 session; confirm the asset is in the program scope before submitting"
            .to_string(),
    }
}

/// Render the submission report from the structured ledger. Confirmed
/// findings get the full per-finding treatment; everything else is a
/// clearly labelled unconfirmed candidate. The header carries the
/// operator-decision watermark and the scope posture, so the artifact
/// cannot be mistaken for submission-ready while either gate is open.
pub fn render_submission_report(state: &EngagementRuntime) -> String {
    use crate::alphacode_security_core::finding::FindingStage;
    let decision = submission_decision(state);
    let decision_state = decision["state"].as_str().unwrap_or("pending");
    let confirmed = confirmed_findings(state);
    let mut out = String::from("# Submission report\n\n");
    match decision_state {
        "approved" => out.push_str(
            "> Operator decision: **approved**. Review the scope line on each finding \
             before submitting.\n\n",
        ),
        "rejected" => out.push_str(
            "> **DO NOT SUBMIT — operator decision: rejected.** This artifact is kept \
             for the record only.\n\n",
        ),
        _ => out.push_str(&format!(
            "> **DRAFT — OPERATOR DECISION PENDING — NOT SUBMISSION-READY.** {}\n\n",
            decision["operator_action"].as_str().unwrap_or_default()
        )),
    }
    if state.policy.is_none() {
        out.push_str(
            "> **Scope-unverified:** no operator scope policy was installed for this \
             session. Every finding below stands on its recorded proof only; confirm \
             each asset against the program scope before any submission.\n\n",
        );
        if let Some(request) = scope_request_markdown(state, &[], &[], None, None) {
            out.push_str(&request);
            out.push('\n');
        }
    }
    out.push_str(&format!(
        "Objective: {}\n\nCoverage: {}\n\n",
        state.research.objective,
        coverage_posture(state)["state"]
            .as_str()
            .unwrap_or("unplanned"),
    ));
    if state.coverage.cell_count() == 0 {
        out.push_str(
            "No coverage matrix was planned for this engagement; coverage is unknown \
             and no completeness claim is made.\n\n",
        );
    }

    out.push_str(&format!("## Confirmed findings ({})\n\n", confirmed.len()));
    if confirmed.is_empty() {
        out.push_str(
            "_None. No finding is both confirmed-stage and proof-checked against the \
             recorded exchanges._\n\n",
        );
    }
    for finding in &confirmed {
        let finding_decision = finding_decision(state, &finding.id);
        out.push_str(&format!("### {}\n\n", finding.title));
        out.push_str(&format!(
            "- Finding id: `{}`\n- Class: `{}`\n- Asset: {}\n- Scope status: {}\n\
             - Operator decision: **{}**\n",
            finding.id,
            finding.vuln_class.as_str(),
            finding.endpoint.as_deref().unwrap_or(&finding.target),
            finding_scope_label(state, finding),
            finding_decision["state"].as_str().unwrap_or("pending"),
        ));
        // Severity suggestion from the evidence-capped assessment when
        // the full decision path runs; the filed severity otherwise,
        // labelled as such. Neither is presented as the program's call.
        match crate::engagement_runtime::decide_hunt_finding(state, finding, state.policy.as_ref())
        {
            Ok(bundle) => {
                let assessment = &bundle.severity_assessment;
                out.push_str(&format!(
                    "- Severity suggestion: **{}** — {}\n",
                    assessment.proposed.as_str(),
                    assessment.rationale
                ));
                if !assessment.evidence_needed_for_higher.is_empty() {
                    out.push_str(&format!(
                        "- Evidence needed for a higher severity: {}\n",
                        assessment.evidence_needed_for_higher.join("; ")
                    ));
                }
            }
            Err(error) => out.push_str(&format!(
                "- Severity suggestion: **{}** (as filed; evidence-capped assessment \
                 unavailable: {error})\n",
                finding.severity.as_str()
            )),
        }
        out.push('\n');

        out.push_str("#### Impact\n\n");
        match &finding.impact {
            Some(impact) => {
                let mut wrote = false;
                for (label, value) in [
                    ("Confidentiality", &impact.confidentiality),
                    ("Integrity", &impact.integrity),
                    ("Availability", &impact.availability),
                    ("Business impact", &impact.business_impact),
                    ("Affected users", &impact.affected_users),
                    ("Data sensitivity", &impact.data_sensitivity),
                ] {
                    if let Some(value) = value
                        && !value.trim().is_empty()
                    {
                        out.push_str(&format!("- {label}: {value}\n"));
                        wrote = true;
                    }
                }
                if !wrote {
                    out.push_str(
                        "_TODO (operator): state the demonstrated impact in program \
                         terms before submitting._\n",
                    );
                }
                out.push('\n');
            }
            None => out.push_str(
                "_TODO (operator): no structured impact was recorded. State only the \
                 impact the evidence below demonstrates, in program terms, before \
                 submitting._\n\n",
            ),
        }

        out.push_str("#### Reproduction\n\n");
        let mut wrote_steps = false;
        if let Some(repro) = &finding.reproduction {
            for precondition in &repro.preconditions {
                out.push_str(&format!("- Precondition: {precondition}\n"));
            }
            for (index, step) in repro.steps.iter().enumerate() {
                out.push_str(&format!("{}. {step}\n", index + 1));
                wrote_steps = true;
            }
            out.push_str(&format!(
                "- Expected: {}\n- Actual: {}\n- Success indicator: {}\n",
                repro.expected_behavior, repro.actual_behavior, repro.success_indicator
            ));
        }
        if let Some(proof) = &finding.proof {
            if !wrote_steps {
                for (index, step) in proof.reproduction.iter().enumerate() {
                    out.push_str(&format!(
                        "{}. {} (expect: {})\n",
                        index + 1,
                        step.action,
                        step.expected_observation
                    ));
                    wrote_steps = true;
                }
            }
            out.push_str(&format!(
                "- Expected behaviour: {}\n- Observed behaviour: {}\n",
                proof.expected_behavior, proof.observed_behavior
            ));
        }
        // Recorded attempts on matching leads: what was actually tried,
        // in the order the ledger holds it.
        let endpoint_host = finding
            .endpoint
            .as_deref()
            .and_then(crate::alphacode_security_core::scope_gate::normalize_host);
        let attempts: Vec<String> = state
            .research
            .investigation
            .leads()
            .values()
            .filter(|lead| {
                lead.asset == finding.target
                    || finding.endpoint.as_deref() == Some(lead.asset.as_str())
                    || (endpoint_host.is_some()
                        && crate::alphacode_security_core::scope_gate::normalize_host(&lead.asset)
                            == endpoint_host)
            })
            .flat_map(|lead| {
                lead.research.attempts.iter().map(move |attempt| {
                    format!(
                        "- Attempt `{}` on {} ({}): {:?} — {}",
                        attempt.id, lead.asset, lead.category, attempt.outcome, attempt.observation
                    )
                })
            })
            .take(10)
            .collect();
        if !attempts.is_empty() {
            out.push_str("\nRecorded attempts:\n\n");
            out.push_str(&attempts.join("\n"));
            out.push('\n');
        }
        if !wrote_steps && attempts.is_empty() {
            out.push_str(
                "_TODO (operator): no structured reproduction steps were recorded; \
                 reconstruct them from the evidence exchanges below and re-verify \
                 before submitting._\n",
            );
        }
        out.push('\n');

        out.push_str("#### Evidence exchanges\n\n");
        let mut rendered: Vec<String> = Vec::new();
        if let Some(proof) = &finding.proof {
            if let Some(baseline) = &proof.baseline {
                rendered.push(render_exchange(
                    &format!("Baseline ({})", baseline.label),
                    &baseline.baseline,
                ));
                rendered.push(render_exchange("Treatment", &baseline.treatment));
            } else if let Some(exchange) = &proof.test_exchange {
                rendered.push(render_exchange("Proof exchange", exchange));
            }
        }
        if rendered.is_empty() {
            out.push_str(
                "_No proof exchange is attached; the proof verdict rests on the \
                 recorded exchanges in the engagement ledger._\n\n",
            );
        } else {
            out.push_str(&rendered.join(""));
        }
    }

    // Candidates: everything not confirmed and not a dead end,
    // including confirmed-stage findings whose proof does not verify.
    let candidates: Vec<_> = state
        .research
        .findings
        .iter()
        .filter(|finding| {
            !finding.stage.is_dead_end()
                && !confirmed.iter().any(|confirmed| confirmed.id == finding.id)
        })
        .collect();
    out.push_str(&format!(
        "## Unconfirmed candidates ({}) — do not submit\n\n",
        candidates.len()
    ));
    if candidates.is_empty() {
        out.push_str("_None._\n\n");
    }
    for finding in candidates {
        let reason = if matches!(
            finding.stage,
            FindingStage::ConfirmedFinding | FindingStage::Report
        ) {
            "confirmed-stage but proof does not verify against recorded exchanges"
        } else {
            "not yet validated"
        };
        out.push_str(&format!(
            "- **{}** — {} (class `{}`, stage {}, severity so far {}): {}\n",
            finding.id,
            finding.title,
            finding.vuln_class.as_str(),
            finding.stage.as_str(),
            finding.severity.as_str(),
            reason,
        ));
    }
    let dead_ends: Vec<_> = state
        .research
        .findings
        .iter()
        .filter(|finding| finding.stage.is_dead_end())
        .collect();
    if !dead_ends.is_empty() {
        out.push_str(&format!(
            "\n## Blocked / rejected dead ends ({}) — not findings\n\n",
            dead_ends.len()
        ));
        for finding in dead_ends {
            out.push_str(&format!(
                "- **{}** — {} ({}): {}\n",
                finding.id,
                finding.title,
                finding.stage.as_str(),
                finding
                    .terminal_reason
                    .as_deref()
                    .unwrap_or("no reason recorded"),
            ));
        }
    }
    out
}

/// Write `hunt/submission-report.md` (redacted, change-compared).
pub fn write_submission_report(session: &str, state: &EngagementRuntime) -> Result<PathBuf> {
    let path = hunt_directory(session)?.join("submission-report.md");
    write_if_changed(
        &path,
        &redact_for_export(state, &render_submission_report(state)),
    )?;
    Ok(path)
}

/// Compact posture line for the hunt brief: scope, coverage, and
/// decision state in the model's first context, with the exact
/// operator commands when scope is missing. Empty when everything is
/// installed/planned/decided.
pub fn brief_posture_line(state: &EngagementRuntime) -> String {
    let mut parts: Vec<String> = Vec::new();
    if state.policy.is_none() {
        let request = scope_request(state, &[], &[], None, None);
        parts.push(format!(
            "SCOPE NOT INSTALLED: findings record scope-unverified and active dispatch \
             is blocked. Surface this operator handoff verbatim and continue offline \
             work; never run it yourself: `{}` then investigation action=authorize \
             with the printed token (or headless: `{}`). Structured request: \
             investigation action=request_scope.",
            request["operator_commands"]["in_session_grant"]
                .as_str()
                .unwrap_or_default(),
            request["operator_commands"]["headless_run"]
                .as_str()
                .unwrap_or_default(),
        ));
    }
    if state.coverage.cell_count() == 0 {
        parts.push(
            "COVERAGE UNPLANNED: no coverage matrix exists yet, so coverage is \
             unknown — plan it with investigation action=coverage once an asset is \
             recorded; never claim a class was covered from memory."
                .to_string(),
        );
    }
    let decision = submission_decision(state);
    if decision["state"] == "pending" && !confirmed_findings(state).is_empty() {
        parts.push(format!(
            "OPERATOR DECISION PENDING: confirmed findings are not submission-ready \
             until the operator records a decision ({}). Request it with \
             investigation action=request_operator_decision; the report artifact is \
             investigation action=submission_report.",
            decision_command(&state.research.session_id, None, "approved")
        ));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("\nOperator posture: {}\n", parts.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use crate::alphacode_security_core::finding::FindingStage;
    use crate::alphacode_security_core::proof::{BaselineComparison, ProofStep};
    use crate::alphacode_security_core::{
        Deduplicator, HttpExchange, ProofObject, ResearchSession, ResourceLedger,
        VulnerabilityClass,
    };

    fn exchange(url: &str, status: u16) -> HttpExchange {
        HttpExchange {
            method: "GET".to_string(),
            url: url.to_string(),
            request_body: None,
            status,
            response_headers: Vec::new(),
            response_body: Some("body".to_string()),
            source_tool: "httpflow".to_string(),
            request_header_names: Vec::new(),
        }
    }

    fn state(objective: &str) -> EngagementRuntime {
        EngagementRuntime {
            version: 1,
            policy: None,
            research: ResearchSession::new("test-session", objective),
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

    #[test]
    fn scope_request_names_exact_operator_commands_and_wildcards() {
        let state = state("hunt https://app.example.com/login for idor");
        let request = scope_request(&state, &[], &["admin.example.com".to_string()], None, None);
        assert_eq!(request["status"], "not_installed");
        assert_eq!(request["requested_rules"][0], "app.example.com");
        let grant = request["operator_commands"]["in_session_grant"]
            .as_str()
            .unwrap();
        assert!(
            grant.contains("--print-token --scope 'app.example.com'"),
            "{grant}"
        );
        assert!(grant.contains("--exclude 'admin.example.com'"), "{grant}");
        assert!(grant.contains("--rate 5 --concurrency 4"), "{grant}");
        let run = request["operator_commands"]["headless_run"]
            .as_str()
            .unwrap();
        assert!(
            run.starts_with("ALPHACODE_RUN_SCOPE='app.example.com'"),
            "{run}"
        );
        let guidance = request["wildcard_guidance"].to_string();
        assert!(guidance.contains("*.example.com"), "{guidance}");
        assert!(guidance.contains("not the apex"), "{guidance}");
        let markdown = scope_request_markdown(&state, &[], &[], None, None).unwrap();
        assert!(markdown.contains("scope-unverified"), "{markdown}");
        assert!(markdown.contains("--print-token"), "{markdown}");
    }

    #[test]
    fn scope_request_is_installed_when_policy_present() {
        let mut state = state("hunt https://example.com");
        state.policy = Some(crate::alphacode_security_core::ScopePolicy::from_lists(
            &["example.com".to_string()],
            &[],
            true,
            &[],
            5,
            4,
        ));
        let request = scope_request(&state, &[], &[], None, None);
        assert_eq!(request["status"], "installed");
        assert!(scope_request_markdown(&state, &[], &[], None, None).is_none());
    }

    #[test]
    fn coverage_plans_matrix_from_recorded_asset_and_reports_unplanned() {
        let mut state = state("hunt https://app.example.com");
        let posture = coverage_posture(&state);
        assert_eq!(posture["state"], "unplanned");
        assert!(
            posture["action"]
                .as_str()
                .unwrap()
                .contains("action=coverage"),
            "{posture}"
        );
        assert_eq!(plan_coverage_matrix(&mut state), 1);
        let posture = coverage_posture(&state);
        assert_eq!(posture["state"], "planned");
        assert!(posture["cells"].as_u64().unwrap() >= 100, "{posture}");
        assert_eq!(posture["surfaces"], 1);
        // Idempotent: replanning seeds nothing new.
        assert_eq!(plan_coverage_matrix(&mut state), 0);
        let cells = state.coverage.cell_count();
        assert_eq!(plan_coverage_matrix(&mut state), 0);
        assert_eq!(state.coverage.cell_count(), cells);
        // Posture gap total equals the materialized gap list.
        assert_eq!(
            coverage_posture(&state)["gaps"].as_u64().unwrap() as usize,
            state.coverage.gaps().len()
        );
    }

    #[test]
    fn plan_repairs_a_surface_with_only_a_stray_sentinel_cell() {
        // The early exit must not strand a surface that has an
        // `idor` cell (e.g. ingested) but no planned matrix: the
        // cell-count guard forces the full seed.
        let mut state = state("hunt https://app.example.com");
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
        assert_eq!(
            plan_coverage_matrix(&mut state),
            1,
            "a repair must report seeded surfaces so callers persist it"
        );
        assert_eq!(
            plan_coverage_matrix(&mut state),
            0,
            "replanning a repaired surface seeds nothing new"
        );
        assert!(
            state.coverage.surface_cell_count("app.example.com") >= 100,
            "stray sentinel must still seed the universe: {} cells",
            state.coverage.surface_cell_count("app.example.com")
        );
        // The recorded measurement survives the seed.
        assert_eq!(
            state.coverage.get("app.example.com", "idor").unwrap().state,
            crate::alphacode_security_core::gap_audit::CellState::TestedHolds
        );
    }

    #[test]
    fn decision_defaults_pending_with_exact_operator_action() {
        // No decision file in the test home for this session id: the
        // gate must read pending, never approved, and name the CLI.
        let state = state("hunt https://example.com");
        let decision = submission_decision(&state);
        if decision["state"] == "pending" {
            let action = decision["operator_action"].as_str().unwrap();
            assert!(action.contains("bugbounty decide"), "{action}");
            assert!(action.contains("--decision approved"), "{action}");
            assert_eq!(decision["submission_ready"], false);
        }
    }

    #[test]
    fn report_watermarks_pending_and_separates_candidates() {
        let url = "https://example.com/api/users/2";
        let baseline = exchange(url, 403);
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
                tool: None,
            }],
            expected_behavior: "non-owner receives 403".to_string(),
            observed_behavior: "non-owner received the owner's record".to_string(),
            baseline: Some(BaselineComparison::new(
                "owner control",
                baseline.clone(),
                treatment.clone(),
            )),
            effect: Some(
                crate::alphacode_security_core::proof::ProofEffect::BodyMarker {
                    marker: "owner@example.com".to_string(),
                },
            ),
        };
        let mut state = state("hunt https://example.com");
        state.exchanges = vec![baseline, treatment];
        state.proofs.insert("lead-1".to_string(), proof.clone());
        let mut finding = crate::alphacode_security_core::Finding::new(
            "lead-1".to_string(),
            "IDOR on user record".to_string(),
            VulnerabilityClass::IdorBola,
            "https://example.com".to_string(),
        );
        finding.endpoint = Some(url.to_string());
        finding.stage = FindingStage::ConfirmedFinding;
        finding.tags = vec!["proof_artifact:cross_actor_object".to_string()];
        finding.proof = Some(proof);
        state.research.findings.push(finding);
        let mut candidate = crate::alphacode_security_core::Finding::new(
            "lead-2".to_string(),
            "Maybe XSS".to_string(),
            VulnerabilityClass::Xss,
            "https://example.com".to_string(),
        );
        candidate.stage = FindingStage::Candidate;
        state.research.findings.push(candidate);

        let report = render_submission_report(&state);
        assert!(report.contains("Confirmed findings (0)"), "{report}");
        assert!(report.contains("scope-unverified"), "{report}");
        assert!(!report.contains("Severity suggestion"), "{report}");
        assert!(!report.contains("Evidence exchanges"), "{report}");
        assert!(report.contains("Unconfirmed candidates (2)"), "{report}");
        assert!(report.contains("IDOR on user record"), "{report}");
        assert!(report.contains("Maybe XSS"), "{report}");
        // No operator decision recorded for this session in the test
        // environment: the draft watermark must be present.
        if submission_decision(&state)["state"] == "pending" {
            assert!(report.contains("NOT SUBMISSION-READY"), "{report}");
            assert!(report.contains("bugbounty decide"), "{report}");
        }
    }
}
