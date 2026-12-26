//! `alphacode bugbounty {doctor,install,list}`
//!
//! The recon tools are external binaries, so a bug-bounty run can fail purely
//! because `subfinder` is not on `PATH`. These commands make that a first-class,
//! inspectable state instead of a confusing `No such file or directory` buried
//! in a tool result.

use serde_json::json;

use crate::alphacode_app_core::bugbounty_doctor::{self, ToolStatus};
use crate::alphacode_app_core::bugbounty_error::BountyError;
use crate::alphacode_app_core::bugbounty_install::{self, InstallOutcome};

/// The pipeline most bug-bounty engagements need, used when `install` is
/// called with no arguments. Deliberately excludes the heavyweight scanners
/// (nmap, sqlmap, nikto) — those are opt-in.
const DEFAULT_PIPELINE: &[&str] = &[
    "subfinder",
    "httpx",
    "dnsx",
    "katana",
    "gau",
    "waybackurls",
    "ffuf",
    "dalfox",
    "nuclei",
];

pub async fn run(args: &crate::cli::args::BugBountyCommand) -> anyhow::Result<()> {
    match args {
        crate::cli::args::BugBountyCommand::Orchestrate {
            target,
            output,
            silent,
            json,
            dry_run,
            resume_run,
            hide_action_targets,
        } => {
            orchestrate(
                target,
                output,
                *silent,
                *json,
                *dry_run,
                *resume_run,
                *hide_action_targets,
            )
            .await
        }
        crate::cli::args::BugBountyCommand::Decide {
            session,
            finding,
            decision,
            by,
            note,
        } => decide(session, finding.as_deref(), decision, by, note),
        crate::cli::args::BugBountyCommand::PrintToken {
            scope,
            exclude,
            rate,
            concurrency,
            valid_hours,
            json,
        } => print_token(scope, exclude, *rate, *concurrency, *valid_hours, *json),
        crate::cli::args::BugBountyCommand::List { json } => list(*json),
        crate::cli::args::BugBountyCommand::Doctor { tools, json } => {
            doctor(tools, *json).await;
            Ok(())
        }
        crate::cli::args::BugBountyCommand::ProgramTemplate { platform } => {
            let program = crate::alphacode_app_core::bugbounty_program::BountyProgram::template(
                crate::alphacode_app_core::bugbounty_program::Platform::parse(platform),
            );
            println!("{}", serde_json::to_string_pretty(&program)?);
            Ok(())
        }
        crate::cli::args::BugBountyCommand::Submissions { dir, json, action } => {
            submissions(dir, *json, action)
        }
        crate::cli::args::BugBountyCommand::Install {
            tools,
            all,
            dry_run,
            json,
        } => {
            if *all {
                let every: Vec<String> = bugbounty_doctor::TOOL_SPECS
                    .iter()
                    .map(|s| s.binary.to_string())
                    .collect();
                install(&every, *dry_run, *json).await
            } else {
                install(tools, *dry_run, *json).await
            }
        }
    }
}

fn list(as_json: bool) -> anyhow::Result<()> {
    let specs = bugbounty_doctor::TOOL_SPECS;
    let rows: Vec<_> = specs
        .iter()
        .map(|s| {
            let step = bugbounty_install::plan_for(s.binary);
            json!({
                "binary": s.binary,
                "purpose": s.purpose,
                "auto_installable": step.is_some(),
                "family": step.as_ref().map(|x| x.family.as_str()),
                "command": step.as_ref().map(|x| x.display()),
                "manual_hint": s.install,
            })
        })
        .collect();

    if as_json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }

    println!("Bug-bounty toolchain\n");
    for (spec, row) in specs.iter().zip(rows.iter()) {
        let _ = spec;
        let mark = if row["auto_installable"].as_bool().unwrap_or(false) {
            "auto"
        } else {
            "manual"
        };
        println!(
            "  {:<14} {:<6} {}",
            row["binary"].as_str().unwrap_or("?"),
            mark,
            spec.purpose
        );
    }
    println!("\n`auto` = `alphacode bugbounty install <name>` works without further setup.");
    Ok(())
}

async fn doctor(tools: &[String], as_json: bool) {
    let report = bugbounty_doctor::probe();
    let wanted: Vec<String> = tools
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();
    let filtered: Vec<_> = report
        .iter()
        .filter(|r| wanted.is_empty() || wanted.iter().any(|w| w == &r.binary.to_ascii_lowercase()))
        .collect();

    // Beyond presence: probe each present tool's version and identity
    // through the compatibility layer, so a wrong binary with the right
    // name (Python vs ProjectDiscovery httpx) is reported here instead
    // of failing scans later.
    let mut probes = Vec::with_capacity(filtered.len());
    for r in &filtered {
        if matches!(r.status, ToolStatus::Present { .. }) {
            probes.push(
                crate::alphacode_app_core::bugbounty_tool_compat::probe_tool(&r.binary).await,
            );
        }
    }

    if as_json {
        let rows: Vec<_> = filtered
            .iter()
            .map(|r| {
                let probe = probes.iter().find(|p| p.binary == r.binary);
                json!({
                    "binary": r.binary,
                    "purpose": r.purpose,
                    "present": matches!(r.status, ToolStatus::Present { .. }),
                    "path": match &r.status {
                        ToolStatus::Present { path } => Value::String(path.clone()),
                        ToolStatus::Missing => Value::Null,
                    },
                    "version": probe.and_then(|p| p.version).map(|v| v.to_string()),
                    "probe_status": probe.map(|p| format!("{:?}", p.status)),
                    "probe_detail": probe.map(|p| p.detail.clone()),
                    "install": bugbounty_install::plan_for(&r.binary).map(|s| s.display()),
                    "manual_hint": r.install_hint,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&rows).unwrap_or_default()
        );
        return;
    }
    for probe in &probes {
        if !probe.is_ready() {
            println!("⚠ {}: {}", probe.binary, probe.detail);
        }
    }

    let mut md = bugbounty_doctor::render_markdown(
        &filtered.iter().map(|r| (*r).clone()).collect::<Vec<_>>(),
    );
    // Point at the one-command fix so the report is actionable rather than
    // just informational.
    let missing: Vec<&str> = filtered
        .iter()
        .filter(|r| matches!(r.status, ToolStatus::Missing))
        .map(|r| r.binary.as_str())
        .collect();
    if !missing.is_empty() {
        let installable: Vec<&str> = missing
            .iter()
            .copied()
            .filter(|b| bugbounty_install::plan_for(b).is_some())
            .collect();
        if !installable.is_empty() {
            md.push_str(&format!(
                "\nInstall the missing pipeline in one step:\n\n    alphacode bugbounty install {}\n",
                installable.join(" ")
            ));
        }
    }
    if !bugbounty_install::go_available() {
        md.push_str(&format!("\n{}\n", bugbounty_install::go_bootstrap_hint()));
    }
    println!("{}", md.trim_end());
}

/// Whether an orchestrate run ended with **no executable coverage** of
/// a single-URL target: the profile is one web service, nothing was
/// found (no verified findings, not even unverified candidates), and
/// at least one task failed because its tool was not found — i.e. the
/// scanner chain never executed, so the zero is an environment fact,
/// not a target fact.
///
/// The v1.1.37 benchmark run is the case this names: orchestrate
/// exited 0 with an honest disposition but zero findings on a
/// single-URL target, largely because the scanner binaries were
/// absent from the machine. Without this verdict, that outcome reads
/// as "target clean". With it, the operator gets the truth plus the
/// playbook path (`alphacode run` with the bugbounty skill), which
/// does not depend on the scanner toolchain.
///
/// Deliberately narrow: a domain target, a run that found anything,
/// or a zero produced by tools that *did* execute (a genuinely quiet
/// target) does not trigger it.
fn no_executable_coverage(
    profile: &crate::alphacode_app_core::bugbounty_orchestrator::TargetProfile,
    summary: &crate::alphacode_app_core::bugbounty_orchestrator::OrchestratorSummary,
    outcomes: &[crate::alphacode_app_core::bugbounty_executor::TaskOutcome],
) -> bool {
    use crate::alphacode_app_core::bugbounty_orchestrator::TargetShape;
    profile.shape == TargetShape::Url
        && summary.verified_findings_found == 0
        && summary.vulnerabilities_found == 0
        && outcomes
            .iter()
            .any(|outcome| outcome.error_category.as_deref() == Some("tool_not_found"))
}

async fn orchestrate(
    target: &str,
    output: &str,
    silent: bool,
    json: bool,
    dry_run: bool,
    resume: bool,
    hide_action_targets: bool,
) -> anyhow::Result<()> {
    use crate::alphacode_app_core::bugbounty_executor;
    use crate::alphacode_app_core::bugbounty_orchestrator::BugBountyOrchestrator;

    let output_dir = std::path::PathBuf::from(output);
    let orchestrator = BugBountyOrchestrator::new(target);

    if !silent && !json {
        println!("Bug Bounty Orchestrator");
        println!("=======================");
        println!("Target: {}", target);
        // Target profile + plan skips, printed before anything runs:
        // the operator sees which playbook the target's shape selected
        // and which steps were omitted as meaningless for it, instead
        // of learning both from a wall of failures afterwards.
        println!("Profile: {}", orchestrator.target_profile.describe());
        for step in crate::alphacode_app_core::bugbounty_orchestrator::plan_skips(
            &orchestrator.target_profile,
        ) {
            println!(
                "Skipped: {} ({}) — {}",
                step.task_id, step.tool, step.reason
            );
        }
        // Tool preflight: missing binaries are named up front with the
        // install command, not discovered one typed failure at a time.
        // A throwaway orchestrator builds the exact plan for this
        // profile so the preflight can never disagree with the run.
        let preview = BugBountyOrchestrator::new(target);
        if preview.initialize().await.is_ok() {
            // Apply the same host-dependent binding the run applies, so the
            // preflight's "missing" list and skipped steps are the ones the
            // run will actually use.
            preview.bind_tool_availability().await;
            let mut planned_tools: Vec<String> = preview
                .get_pending_tasks()
                .await
                .iter()
                .map(|task| task.tool.clone())
                .collect();
            planned_tools.sort();
            planned_tools.dedup();
            let missing: Vec<&str> = planned_tools
                .iter()
                .map(String::as_str)
                .filter(|tool| !matches!(bugbounty_doctor::which(tool), ToolStatus::Present { .. }))
                .collect();
            if !missing.is_empty() {
                println!(
                    "Preflight: {} planned tool(s) not installed: {} — affected steps fail \
                     with a typed error unless a fallback substitutes; install with: \
                     alphacode bugbounty install {}",
                    missing.len(),
                    missing.join(", "),
                    missing.join(" ")
                );
            }
            // Plan-time tool-availability binding: steps initialize()
            // already removed because their whole tool chain is
            // missing. Printed from the preview's recorded skips (the
            // profile skips were already printed above), so the plan
            // the operator reads is the plan that will run.
            let profile_skip_ids: std::collections::HashSet<String> =
                crate::alphacode_app_core::bugbounty_orchestrator::plan_skips(
                    &preview.target_profile,
                )
                .iter()
                .map(|step| step.task_id.clone())
                .collect();
            for step in preview.skipped_plan_steps.read().await.iter() {
                if !profile_skip_ids.contains(&step.task_id) {
                    println!(
                        "Skipped: {} ({}) — {}",
                        step.task_id, step.tool, step.reason
                    );
                }
            }
        }
        // Hunt-start scope confirmation (P-7): the effective scope is
        // printed before anything runs, in the same summary form the
        // status area shows while the hunt runs.
        match bugbounty_executor::scope_summary_for_run(&orchestrator, &output_dir) {
            Ok(summary) => println!("Scope: {}", summary),
            Err(err) => println!("Scope: (unavailable: {err})"),
        }
        println!("Output: {}", output_dir.display());
        println!();
    }

    if dry_run {
        orchestrator.initialize().await?;
        // The dry run must describe the plan that would actually run, so it
        // applies the same tool-availability binding the run does.
        orchestrator.bind_tool_availability().await;
        let tasks = orchestrator.get_pending_tasks().await;
        if json {
            let rows: Vec<_> = tasks
                .iter()
                .map(|t| {
                    // Per-action target display (R-8): every planned
                    // action names the exact target it will act on,
                    // unless --hide-action-targets was passed.
                    let mut row = json!({
                        "id": t.id,
                        "name": t.name,
                        "tool": t.tool,
                        "phase": format!("{:?}", t.phase),
                        "dependencies": t.dependencies,
                        "estimated_seconds": t.estimated_duration,
                    });
                    if !hide_action_targets {
                        row["target"] = json!(target);
                    }
                    row
                })
                .collect();
            println!("{}", serde_json::to_string_pretty(&rows)?);
            return Ok(());
        }
        println!("Dry run — showing planned tasks:");
        println!();
        for task in &tasks {
            if hide_action_targets {
                println!(
                    "  [{}] {} — {}",
                    task.phase.description(),
                    task.name,
                    task.description
                );
            } else {
                println!(
                    "  [{}] {} — {} → {}",
                    task.phase.description(),
                    task.name,
                    task.description,
                    target
                );
            }
        }
        return Ok(());
    }

    // A typed failure names its category and recovery hint on stderr
    // before the error propagates to the top-level printer, so a
    // failed run says *what kind* of failure it was, not just the
    // message.
    let outcomes = match bugbounty_executor::run_workflow(&orchestrator, &output_dir, resume).await
    {
        Ok(outcomes) => outcomes,
        Err(err) => {
            if let Some(bounty) = err.downcast_ref::<BountyError>() {
                eprintln!("bug bounty failed [{}]: {err}", bounty.category());
                if let Some(hint) = bounty.recovery_hint() {
                    eprintln!("recovery: {hint}");
                }
            }
            // Partial emission: a failed or interrupted run must still
            // say what it produced. The state snapshot in the output
            // directory is resumable; name it, the progress so far, and
            // the resume path instead of letting the run end on a bare
            // error with its findings trapped in the state file.
            let summary = orchestrator.get_summary().await;
            eprintln!(
                "STATUS: incomplete — partial results preserved in {}",
                output_dir.display()
            );
            eprintln!("partial progress: {summary}");
            eprintln!("re-run with --resume to continue from the preserved state");
            return Err(err);
        }
    };

    let summary = orchestrator.get_summary().await;
    let disposition = bugbounty_executor::workflow_disposition(&orchestrator).await;
    let no_coverage = no_executable_coverage(&orchestrator.target_profile, &summary, &outcomes);
    // The class × asset work the graph cannot execute. It is not a scanner
    // queue, so it never runs here; publishing it is what turns a coverage
    // gap into an instruction the reasoning agent can act on.
    let agent_work = orchestrator.agent_worklist(12).await;

    if json {
        let payload = json!({
            "summary": summary,
            "workflow_disposition": disposition,
            "agent_worklist": agent_work
                .iter()
                .map(|task| json!({
                    "task": task.id,
                    "class": task.params.get("vuln_class"),
                    "asset": task.params.get("asset"),
                    "instruction": task.description,
                }))
                .collect::<Vec<_>>(),
            "coverage_verdict": if no_coverage {
                json!("no_executable_coverage")
            } else {
                json!(null)
            },
            "outcomes": outcomes
                .iter()
                .map(|o| json!({
                    "task": o.task_id,
                    "ok": o.ok,
                    "partial": o.partial,
                    "error_category": o.error_category,
                    "note": o.note,
                    "summary": o.summary.as_ref().map(|s| s.to_json()),
                }))
                .collect::<Vec<_>>(),
            "report": output_dir.join("report.md").display().to_string(),
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
        return Ok(());
    }

    if !silent {
        println!();
        for outcome in &outcomes {
            let mark = if outcome.ok { "✓" } else { "✗" };
            println!("{mark} {}: {}", outcome.task_id, outcome.note);
        }
        println!();
    }
    println!("{}", summary);
    println!("Workflow disposition: {disposition}");
    if !agent_work.is_empty() {
        // These classes have no scanner binary: they are minimum honest probes
        // for the agent, ranked by impact ceiling. Printing them is the
        // handoff — a hunt that ends here has named work, not an untested
        // silence.
        println!(
            "\nAgent work list ({} outstanding, ranked by impact):",
            agent_work.len()
        );
        for task in &agent_work {
            let class = task
                .params
                .get("vuln_class")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("?");
            let asset = task
                .params
                .get("asset")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("?");
            println!("  - {class} on {asset}");
        }
        println!(
            "  Hunt these with: alphacode run \"Use the bugbounty skill to work the \
             agent_worklist for {target} and report only verified findings\""
        );
    }
    if no_coverage {
        // A clean zero would be a lie about this run: the target was
        // never hunted, because the scanner chain could not execute.
        // Say so, and hand the operator the playbook path that does
        // not depend on the scanner toolchain.
        println!("\nCOVERAGE VERDICT: no executable coverage.");
        println!(
            "The scanner chain could not execute against this single-URL target \
             (required tools were not found), and the run produced no findings \
             or candidates. This is not a clean result — the target was not hunted."
        );
        println!("To hunt it with the agent playbook path instead, run:");
        println!(
            "  alphacode run \"Use the bugbounty skill to hunt {target} and report only verified findings\""
        );
    }
    let failed = outcomes.iter().filter(|o| !o.ok).count();
    let partial = outcomes.iter().filter(|o| o.ok && o.partial).count();
    if failed > 0 {
        println!(
            "\n{failed} task(s) failed. Re-run with --resume to retry only what did not complete."
        );
    }
    if partial > 0 {
        println!(
            "\n{partial} task(s) finished with partial coverage (failed or deferred inputs). Re-run with --resume to attempt the rest."
        );
    }
    // Exit status reflects coverage, not tool availability. A task that
    // was attempted and failed with a typed error (a missing binary, a
    // refused input) is a reported gap, not a failed run — the v1.1.36
    // benchmark run exited 1 purely because recon tools were missing or
    // mis-fed, even though the honest outcome was "these steps could
    // not run". The run fails only when nothing completed at all, or
    // when planned work was never even attempted (starved behind a
    // dependency), because that is the outcome the report cannot
    // explain from outcomes alone.
    if failed > 0 || partial > 0 {
        let attempted: std::collections::HashSet<&str> =
            outcomes.iter().map(|o| o.task_id.as_str()).collect();
        let terminal = orchestrator.terminal_task_failures.read().await;
        let starved: Vec<String> = orchestrator
            .get_pending_tasks()
            .await
            .iter()
            .filter(|task| {
                !attempted.contains(task.id.as_str()) && !terminal.contains_key(&task.id)
            })
            .map(|task| task.id.clone())
            .collect();
        drop(terminal);
        if summary.completed_tasks == 0 || !starved.is_empty() {
            if !starved.is_empty() {
                println!(
                    "\n{} task(s) were never attempted: {}",
                    starved.len(),
                    starved.join(", ")
                );
            }
            anyhow::bail!(
                "bug bounty workflow incomplete: {failed} failed, {partial} partial; re-run with --resume to retry only what did not complete"
            );
        }
        if !silent && !json {
            println!(
                "\nPartial success: every planned task was attempted; {} completed, \
                 {failed} failed with typed errors (see report).",
                summary.completed_tasks
            );
        }
    }
    Ok(())
}

// `Value` is only referenced in the JSON branch above.
use serde_json::Value;

/// Drive the submission transaction ledger of one hunt directory.
///
/// Every mutating action loads the ledger, applies exactly one guarded
/// transition through
/// [`crate::alphacode_app_core::bugbounty_submission::SubmissionLedger`],
/// and saves it back — so the CLI, the agent, and a resumed session all
/// see the same authoritative submission state.
/// Issue and install an engagement grant, then print the token.
///
/// The token is the operator's own proof-of-intent for an in-session
/// authorization. It is written owner-only and echoed once, because the agent
/// needs to be handed it deliberately; it is never derived from anything the
/// agent controls.
/// Record the operator's submission decision. Operator-terminal
/// only in effect: agent tools refuse both this invocation
/// (command-risk gate) and the decision file it writes.
fn decide(
    session: &str,
    finding: Option<&str>,
    decision: &str,
    by: &str,
    note: &str,
) -> anyhow::Result<()> {
    let record = crate::alphacode_app_core::operator_handoff::record_operator_decision(
        session, finding, decision, by, note,
    )?;
    println!(
        "Operator decision recorded: {} for session {}{} by {} at {}",
        record.decision,
        record.session_id,
        record
            .finding_id
            .as_deref()
            .map(|id| format!(" finding {id}"))
            .unwrap_or_default(),
        record.decided_by,
        record.decided_at,
    );
    if record.decision == "approved" {
        println!(
            "The submission report is no longer watermarked pending; review each \
             finding's scope line before submitting."
        );
    }
    Ok(())
}

fn print_token(
    scope: &[String],
    exclude: &[String],
    rate: u32,
    concurrency: u32,
    valid_hours: i64,
    json: bool,
) -> anyhow::Result<()> {
    use crate::alphacode_security_core::engagement_grant::{self, EngagementGrant};

    let Some(path) = engagement_grant::grant_path() else {
        anyhow::bail!("could not resolve the Alphacode config directory; no grant was written");
    };
    let token = engagement_grant::fresh_token();
    let grant = EngagementGrant::issue(
        token.clone(),
        "cli:bugbounty --print-token",
        scope,
        exclude,
        rate,
        concurrency,
        valid_hours.saturating_mul(3600),
    )?;
    engagement_grant::write_to(&path, &grant)?;

    // Warn about grant shapes that exclude more than operators usually
    // intend (URL-prefix = exact origin only, subdomains fail-closed out)
    // at issue time, not after five refused probes in-session.
    for warning in crate::alphacode_security_core::scope_gate::grant_warnings(scope) {
        eprintln!("warning: {warning}");
    }

    if json {
        println!("{}", serde_json::to_string_pretty(&grant)?);
        return Ok(());
    }
    println!("Engagement grant written to {}", path.display());
    println!("  scope:       {}", grant.in_scope.join(", "));
    if !grant.out_of_scope.is_empty() {
        println!("  exclusions:  {}", grant.out_of_scope.join(", "));
    }
    println!(
        "  rate:        {} req/s, {} concurrent",
        grant.max_rate_rps, grant.max_concurrent
    );
    println!("  expires:     {}", grant.expires_at);
    println!();
    println!("Token (give this to the agent for `investigation` action=authorize):");
    println!("{token}");
    println!();
    println!(
        "The agent cannot create or widen this grant: its write tools refuse the config \
         directory, and the token must match the installed file."
    );
    Ok(())
}

fn submissions(
    dir: &str,
    as_json: bool,
    action: &crate::cli::args::SubmissionCommand,
) -> anyhow::Result<()> {
    use crate::alphacode_app_core::bugbounty_program::{BountyProgram, Platform};
    use crate::alphacode_app_core::bugbounty_submission::{
        SubmissionLedger, evaluate_reportability,
    };
    use crate::cli::args::SubmissionCommand;

    let dir_path = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir_path)?;
    let mut ledger = SubmissionLedger::load(&dir_path)?;

    let print_record = |ledger: &SubmissionLedger, finding_id: &str| -> anyhow::Result<()> {
        match ledger.record_for(finding_id) {
            Some(record) => {
                if as_json {
                    println!("{}", serde_json::to_string_pretty(record)?);
                } else {
                    println!(
                        "{}: {} (platform: {}, report id: {})",
                        record.finding_id,
                        record.state.as_str(),
                        record.platform,
                        record.platform_report_id.as_deref().unwrap_or("none"),
                    );
                }
                Ok(())
            }
            None => anyhow::bail!("no submission record for finding '{finding_id}'"),
        }
    };

    match action {
        SubmissionCommand::List => {
            if as_json {
                println!("{}", serde_json::to_string_pretty(&ledger)?);
            } else if ledger.records.is_empty() {
                println!("No submissions recorded in {}", dir_path.display());
            } else {
                for record in &ledger.records {
                    println!(
                        "{}: {} — {}",
                        record.finding_id,
                        record.state.as_str(),
                        record.title
                    );
                }
            }
            Ok(())
        }
        SubmissionCommand::Begin {
            finding,
            title,
            root_cause,
            platform,
        } => {
            let platform = match platform {
                Some(label) => Platform::parse(label),
                None => BountyProgram::load_from_dir(&dir_path)?
                    .map(|p| p.platform)
                    .unwrap_or(Platform::HackerOne),
            };
            ledger.create(finding, title, root_cause.clone(), &platform, "cli")?;
            ledger.save(&dir_path)?;
            print_record(&ledger, finding)
        }
        SubmissionCommand::Validate {
            finding_id,
            finding,
            observed,
        } => {
            let program = BountyProgram::load_from_dir(&dir_path)?.ok_or_else(|| {
                anyhow::anyhow!(
                    "no program.json in {}; the gate cannot evaluate scope or policy without the program",
                    dir_path.display()
                )
            })?;
            let finding_bytes = std::fs::read(finding)?;
            let finding: crate::alphacode_security_core::finding::Finding =
                serde_json::from_slice(&finding_bytes)?;
            let observed: Vec<crate::alphacode_security_core::proof::HttpExchange> = match observed
            {
                Some(path) => serde_json::from_slice(&std::fs::read(path)?)?,
                None => Vec::new(),
            };
            let verdict =
                evaluate_reportability(&finding, &program, &observed, &program.known_reports);
            if as_json {
                println!("{}", serde_json::to_string_pretty(&verdict)?);
            } else {
                for check in &verdict.checks {
                    println!(
                        "[{}] {}: {}",
                        if check.passed { "pass" } else { "FAIL" },
                        check.gate,
                        check.detail
                    );
                }
                println!(
                    "verdict: {}",
                    if verdict.passed {
                        "reportable"
                    } else {
                        "NOT reportable"
                    }
                );
            }
            // The verdict is recorded against the submission transaction
            // when one exists; a failing gate is reported, not hidden.
            if ledger.record_for(finding_id).is_some() {
                let result = ledger.validate(finding_id, &verdict, "cli");
                ledger.save(&dir_path)?;
                result?;
            }
            Ok(())
        }
        SubmissionCommand::Draft { finding } => {
            ledger.mark_report_drafted(finding, "cli")?;
            ledger.save(&dir_path)?;
            print_record(&ledger, finding)
        }
        SubmissionCommand::RequestApproval { finding } => {
            ledger.request_approval(finding, "cli")?;
            ledger.save(&dir_path)?;
            print_record(&ledger, finding)
        }
        SubmissionCommand::Approve { finding, by, note } => {
            ledger.approve(finding, by, note)?;
            ledger.save(&dir_path)?;
            print_record(&ledger, finding)
        }
        SubmissionCommand::Start { finding } => {
            ledger.begin_submission(finding, "cli")?;
            ledger.save(&dir_path)?;
            print_record(&ledger, finding)
        }
        SubmissionCommand::Uncertain { finding, note } => {
            ledger.mark_uncertain(finding, "cli", note)?;
            ledger.save(&dir_path)?;
            print_record(&ledger, finding)
        }
        SubmissionCommand::Reconcile {
            finding,
            report_id,
            by,
            note,
        } => {
            ledger.reconcile(finding, report_id.as_deref(), by, note)?;
            ledger.save(&dir_path)?;
            print_record(&ledger, finding)
        }
        SubmissionCommand::Confirm { finding, report_id } => {
            ledger.confirm_submitted(finding, report_id, "cli")?;
            ledger.save(&dir_path)?;
            print_record(&ledger, finding)
        }
        SubmissionCommand::Triage { finding } => {
            ledger.mark_triaged(finding, "cli")?;
            ledger.save(&dir_path)?;
            print_record(&ledger, finding)
        }
        SubmissionCommand::Close {
            finding,
            resolved,
            note,
        } => {
            ledger.close(finding, *resolved, "cli", note)?;
            ledger.save(&dir_path)?;
            print_record(&ledger, finding)
        }
    }
}

async fn install(tools: &[String], dry_run: bool, as_json: bool) -> anyhow::Result<()> {
    let requested: Vec<String> = if tools.is_empty() {
        DEFAULT_PIPELINE.iter().map(|s| (*s).to_string()).collect()
    } else {
        tools.to_vec()
    };

    if dry_run {
        let rows: Vec<_> = requested
            .iter()
            .map(|b| match bugbounty_install::plan_for(b) {
                Some(step) => json!({
                    "binary": b,
                    "would_run": step.display(),
                    "family": step.family.as_str(),
                    "already_present": matches!(bugbounty_doctor::which(b), ToolStatus::Present { .. }),
                }),
                None => json!({
                    "binary": b,
                    "would_run": Value::Null,
                    "reason": "no automated installer; see `alphacode bugbounty list`",
                }),
            })
            .collect();
        if as_json {
            println!("{}", serde_json::to_string_pretty(&rows)?);
        } else {
            println!("Dry run — nothing installed.\n");
            for row in &rows {
                let bin = row["binary"].as_str().unwrap_or("?");
                match row["would_run"].as_str() {
                    Some(cmd) => println!("  {bin:<14} would run: {cmd}"),
                    None => println!(
                        "  {bin:<14} skipped: {}",
                        row["reason"].as_str().unwrap_or("no installer")
                    ),
                }
            }
        }
        return Ok(());
    }

    if !as_json {
        println!("Installing {} tool(s)...\n", requested.len());
        if !bugbounty_install::go_available() {
            println!("{}\n", bugbounty_install::go_bootstrap_hint());
        }
    }

    // The operator ran this command themselves: that is the consent
    // system-package-manager installs require.
    let results = bugbounty_install::install_all_operator(&requested).await;

    if as_json {
        let rows: Vec<_> = results
            .iter()
            .map(|(bin, outcome)| json!({ "binary": bin, "outcome": outcome }))
            .collect();
        println!("{}", serde_json::to_string_pretty(&rows)?);
    } else {
        for (bin, outcome) in &results {
            let line = match outcome {
                InstallOutcome::AlreadyPresent { path } => format!("already present ({path})"),
                InstallOutcome::Installed { path } => format!("installed ({path})"),
                InstallOutcome::InstalledButNotOnPath { hint, .. } => {
                    format!("installed but not on PATH: {hint}")
                }
                InstallOutcome::Failed { output } => format!("FAILED: {output}"),
                InstallOutcome::MissingPrerequisite { hint, .. } => hint.clone(),
                InstallOutcome::Skipped { reason } => reason.clone(),
                InstallOutcome::TimedOut => "timed out".to_string(),
            };
            println!("  {bin:<14} {line}");
        }
    }

    // A non-zero exit lets CI / scripts detect a partial failure. Only hard
    // failures count; "installed but not on PATH" is a user-actionable
    // warning, not a build break.
    let hard_failures = results.iter().filter(|(_, o)| {
        matches!(
            o,
            InstallOutcome::Failed { .. }
                | InstallOutcome::TimedOut
                | InstallOutcome::MissingPrerequisite { .. }
        )
    });
    if hard_failures.count() > 0 {
        anyhow::bail!("one or more tools failed to install");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::no_executable_coverage;
    use crate::alphacode_app_core::bugbounty_executor::TaskOutcome;
    use crate::alphacode_app_core::bugbounty_orchestrator::{
        BountyPhase, OrchestratorSummary, classify_target,
    };

    fn summary(verified: usize, candidates: usize) -> OrchestratorSummary {
        OrchestratorSummary {
            target: "http://127.0.0.1:3000".to_string(),
            current_phase: BountyPhase::Complete,
            total_tasks: 21,
            completed_tasks: 20,
            pending_tasks: 1,
            subdomains_found: 0,
            urls_found: 3,
            vulnerabilities_found: candidates,
            verified_findings_found: verified,
            exchanges_observed: 0,
            ports_found: 1,
            services_found: 1,
            partial_task_attempts: 0,
            deferred_tool_calls: 0,
        }
    }

    fn outcome(category: Option<&str>) -> TaskOutcome {
        TaskOutcome {
            task_id: "scan".to_string(),
            ok: category.is_none(),
            partial: false,
            note: String::new(),
            error_category: category.map(str::to_string),
            summary: None,
        }
    }

    #[test]
    fn verdict_fires_for_the_benchmark_case() {
        // Single-URL target, zero findings, scanner binary missing.
        let profile = classify_target("http://127.0.0.1:3000");
        let outcomes = vec![outcome(Some("tool_not_found")), outcome(None)];
        assert!(no_executable_coverage(&profile, &summary(0, 0), &outcomes));
    }

    #[test]
    fn verdict_stays_quiet_when_the_chain_executed_or_found_something() {
        let profile = classify_target("http://127.0.0.1:3000");
        // Tools ran and simply found nothing: a genuine quiet target.
        let ran = vec![outcome(None), outcome(Some("tool_timeout"))];
        assert!(!no_executable_coverage(&profile, &summary(0, 0), &ran));
        // A candidate exists: the chain executed and produced a lead.
        let missing = vec![outcome(Some("tool_not_found"))];
        assert!(!no_executable_coverage(&profile, &summary(0, 1), &missing));
        assert!(!no_executable_coverage(&profile, &summary(1, 0), &missing));
        // Domain targets have recon value even when scanners are absent.
        let domain = classify_target("example.com");
        assert!(!no_executable_coverage(&domain, &summary(0, 0), &missing));
    }
}
