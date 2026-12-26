//! Single message.
use super::*;

/// Headless entry: guarantees the machine-readable contract on
/// *every* failure path, including ones before the agent exists
/// (provider init, route guard). Previously `--json` printed nothing
/// on failure and a script had to scrape stderr; now it always gets
/// one report object, and `--ndjson` always ends with an `error`
/// event. Exit status is unchanged: failure still returns `Err`.
pub async fn run_single_message_command(
    choice: &super::super::provider_init::ProviderChoice,
    model: Option<&str>,
    resume_session: Option<&str>,
    message: &str,
    emit_json: bool,
    emit_ndjson: bool,
) -> Result<()> {
    let mut terminal_printed = false;
    let outcome = run_single_message_command_inner(
        choice,
        model,
        resume_session,
        message,
        emit_json,
        emit_ndjson,
        &mut terminal_printed,
    )
    .await;
    if let Err(err) = &outcome
        && !terminal_printed
    {
        if emit_json {
            let report = RunCommandReport {
                schema_version: HEADLESS_SCHEMA_VERSION,
                status: "failed",
                session_id: None,
                provider: None,
                text: String::new(),
                usage: None,
                error: Some(headless_error_object(err)),
                run_record: None,
            };
            if let Ok(json) = serde_json::to_string_pretty(&report) {
                println!("{json}");
            }
        } else if emit_ndjson {
            let error = headless_error_object(err);
            let mut stdout = std::io::stdout().lock();
            let _ = write_json_line(
                &mut stdout,
                &serde_json::json!({
                    "type": "error",
                    "schema_version": HEADLESS_SCHEMA_VERSION,
                    "session_id": null,
                    "provider": null,
                    "message": error.message,
                    "error": error,
                }),
            );
        }
    }
    outcome
}

/// Classify a headless failure into the stable error object.
pub(super) fn headless_error_object(err: &anyhow::Error) -> HeadlessError {
    let stalled = err
        .downcast_ref::<super::run_supervisor::StallError>()
        .is_some();
    let message = format!("{err:#}");
    HeadlessError {
        code: if stalled { "stall" } else { "run_failed" },
        message: crate::alphacode_core::util::truncate_str(&message, 2_000).to_string(),
        retryable: stalled,
    }
}

async fn run_single_message_command_inner(
    choice: &super::super::provider_init::ProviderChoice,
    model: Option<&str>,
    resume_session: Option<&str>,
    message: &str,
    emit_json: bool,
    emit_ndjson: bool,
    terminal_printed: &mut bool,
) -> Result<()> {
    let mut work_time = super::super::work_time::WorkTime::new(
        !emit_json && !emit_ndjson && !super::super::output::quiet_enabled(),
    );
    // Session-layer route guard: cap concurrent sessions per route,
    // queue visibly instead of piling onto a saturated route, and refuse
    // to launch onto a route whose recent sessions kept stalling. Held
    // for the whole run; dropping releases the slot. This is not part of
    // the provider retry core — see route_guard.rs.
    let mut route_guards = super::route_guard::acquire_for_choice(&format!("{choice:?}")).await?;
    // Scripted output modes must follow the same noninteractive provider
    // setup as plain runs, including when no credentials are available.
    let provider = super::super::provider_init::init_provider_for_validation(choice, model).await?;
    // The resolved provider can reveal the free route under a key the
    // pre-init route key did not name (a profile chosen outside the CLI
    // flags); hold that route's slot too in that case.
    if provider.name() == crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE_ID
        && route_guards
            .iter()
            .all(|guard| guard.route() != crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE_ID)
    {
        route_guards.push(
            super::route_guard::RouteGuard::acquire(
                crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE_ID,
            )
            .await?,
        );
    }
    let _route_guards = route_guards;
    let registry = crate::tool::Registry::new(provider.clone()).await;
    // Load MCP servers from ~/.alphacode/mcp.json so headless `alphacode run` has the
    // same `mcp__*` tools as interactive/server sessions. This is non-blocking:
    // `register_mcp_tools` advertises cached tool schemas synchronously (so the
    // first locked tool snapshot already contains MCP tools, for zero
    // prompt-cache miss) and connects in the background (connect-on-first-call).
    // For a short single-message run, startup latency is unchanged.
    // (#390, #206 Phase 2)
    if run_command_mcp_enabled() {
        registry.register_mcp_tools(None, None, None).await;
        // Cold-cache gap: when a configured MCP server has no cached schema yet
        // (first ever use, or reconfigured), advertise-early registers nothing
        // for it, and a single-turn `alphacode run` locks its tool snapshot before
        // the background connection finishes, so the model would never see those
        // tools. Long-lived sessions recover on a later turn, but `alphacode run`
        // has no later turn. So, only when the cache is cold for some configured
        // server, briefly wait for the first connection to register tools before
        // the agent runs. Warm runs skip this entirely and stay instant. (#390)
        wait_for_cold_cache_mcp_tools(&registry).await;
    }
    let mut agent = crate::agent::Agent::new(provider.clone(), registry);
    restore_agent_session_if_requested(&mut agent, resume_session)?;

    // Operator-declared engagement scope for headless runs. Interactive
    // sessions install a scope when the operator starts an engagement,
    // but `alphacode run` had no channel to declare one, so the
    // scope-gated loopback allowance in the fetch guard could never
    // engage headlessly: an authorised localhost target was refused as
    // SSRF even though the operator had directed the run at it. The
    // variable is read from this process's own environment — set by
    // the operator's shell before launch, never by the agent — so
    // installing it cannot widen scope mid-run; a declaration with no
    // parseable pattern installs nothing (fail closed, as before).
    if let Some(policy) = run_scope_policy_from_env() {
        // Record the operator grant with the policy: finalize/report
        // surfaces name who authorized the scope, and the grant
        // persists into the engagement state (audit P3).
        let grant =
            crate::tool::scope::ScopeGrant::new(format!("operator_env:{RUN_SCOPE_ENV}"), &policy);
        crate::tool::scope::set_session_scope_with_grant(agent.session_id(), policy.clone(), grant);
        // stderr, never stdout: capture mode parses stdout.
        eprintln!(
            "alphacode run: engagement scope installed from {}: {}",
            RUN_SCOPE_ENV,
            policy.summary()
        );
    } else if std::env::var_os(RUN_SCOPE_ENV).is_some() {
        eprintln!(
            "alphacode run: {} is set but no scope pattern parsed; \
             running without an engagement scope.",
            RUN_SCOPE_ENV
        );
    }

    // Progress-based stall supervision + the durable run record: a run
    // whose transport hangs silently is aborted with a diagnosis and a
    // non-zero exit instead of hanging forever (see run_supervisor).
    let mode = if emit_json {
        "capture"
    } else if emit_ndjson {
        "ndjson"
    } else {
        "plain"
    };
    // Stall auto-resume (orchestration layer only — the provider retry
    // core is untouched): when the supervisor aborts a turn for a
    // transport stall, the run resumes the *same session* with a
    // continuation message instead of dying on the first hang. The
    // AlphaBench v1.1.38 run needed two manual resumes to finish; the
    // session state (todos, findings ledger, coverage ledger, recorded
    // evidence) persists across resumes, so a resumed attempt picks up
    // where the stalled one stopped. Bounded by the progress-keyed
    // ResumeBudget (see run_supervisor): progress between stalls
    // re-arms the budget, only consecutive no-progress stalls count
    // toward exhaustion, and a total cap bounds the invocation; a
    // stall past the bound is reported exactly as before. The budget's
    // baseline is the session's progress at invocation start, so a
    // resumed session's earlier work is not mistaken for new progress.
    let mut resume_budget = super::run_supervisor::ResumeBudget::new(
        super::run_supervisor::AutoResumePolicy::from_env(),
        &super::run_supervisor::sample_session(agent.session_id()),
    );
    let mut attempt_message = message.to_string();
    // One continuation state per user request, threaded through every
    // stall-resume attempt below: turn count, shared synthetic budget,
    // confidence-poke cap, and the no-progress tracker all survive a
    // resume instead of resetting per attempt.
    let mut poke_state = RunPokeState::new(run_command_auto_poke_max_turns());
    loop {
        let mut supervisor = super::run_supervisor::RunSupervisor::new(agent.session_id(), mode);
        let outcome: Result<()> = async {
            if emit_json {
                let text = run_single_message_command_capture_with_auto_poke(
                    &mut agent,
                    &mut supervisor,
                    &attempt_message,
                    &mut poke_state,
                )
                .await?;
                let report = RunCommandReport {
                    schema_version: HEADLESS_SCHEMA_VERSION,
                    status: "completed",
                    session_id: Some(agent.session_id().to_string()),
                    provider: Some(provider.name().to_string()),
                    text,
                    usage: Some(agent.last_usage().clone()),
                    error: None,
                    run_record: supervisor
                        .record_path()
                        .map(|path| path.display().to_string()),
                };
                println!("{}", serde_json::to_string_pretty(&report)?);
                *terminal_printed = true;
            } else if emit_ndjson {
                run_single_message_command_ndjson(
                    &mut agent,
                    &mut supervisor,
                    provider.clone(),
                    &attempt_message,
                    &mut poke_state,
                    terminal_printed,
                )
                .await?;
            } else {
                run_single_message_command_plain_with_auto_poke(
                    &mut agent,
                    &mut supervisor,
                    &attempt_message,
                    &mut poke_state,
                )
                .await?;
            }
            Ok(())
        }
        .await;
        match outcome {
            Ok(()) => {
                supervisor.finish("completed", None);
                // Final findings-ledger flush at the termination
                // path: a hunt ending between transactions still
                // leaves its ledger current.
                crate::engagement_runtime::finalize_flush(agent.session_id(), "completed");
                work_time.set_outcome("finished");
                return Ok(());
            }
            Err(err) => {
                let may_resume = err
                    .downcast_ref::<super::run_supervisor::StallError>()
                    .is_some_and(|stall| {
                        resume_budget.record_stall(
                            stall.kind(),
                            &super::run_supervisor::ProgressSample {
                                cumulative_tokens: stall.report.cumulative_tokens,
                                turns: stall.report.turns,
                                last_activity_age_secs: Some(stall.report.idle_for.as_secs()),
                            },
                        )
                    });
                // A stall resume is itself a synthetic continuation of
                // this request, so it draws from the same shared
                // budget as every poke; a spent budget ends the run
                // with the stall diagnosis instead of resuming forever.
                if may_resume && (!run_command_auto_poke_enabled() || poke_state.spend_synthetic())
                {
                    // stderr, never stdout: capture mode parses
                    // stdout as the JSON report.
                    //
                    // The session id is deliberately not printed here:
                    // logging a session identifier in cleartext is a
                    // CodeQL "cleartext logging of sensitive information"
                    // finding, and the run is already identified by the
                    // supervisor record on disk. "the same session" is
                    // enough for an operator reading the retry notice.
                    eprintln!(
                        "alphacode run: the turn stalled ({}) — auto-resuming the same \
                         session (resume {} total, {} consecutive without progress). \
                         Set {}=0 to disable.",
                        err,
                        resume_budget.total_resumes(),
                        resume_budget.consecutive_no_progress(),
                        super::run_supervisor::AUTO_RESUME_ENV,
                    );
                    // Flush before handoff, and resume with the
                    // synthetic continuation carrying the original
                    // brief, so task-text routing (security skill,
                    // ledger, gates) survives the stall (audit P4).
                    crate::engagement_runtime::flush_session_state(agent.session_id());
                    attempt_message = super::run_supervisor::auto_resume_continuation(message);
                    // The stalled attempt's record already carries
                    // its "stalled" verdict; the next attempt's
                    // supervisor overwrites the record as running,
                    // and the final attempt's outcome is what the
                    // record ends with.
                    continue;
                }
                supervisor.finish("failed", Some(err.to_string()));
                crate::engagement_runtime::finalize_flush(agent.session_id(), "failed");
                work_time.set_outcome("failed");
                if emit_json && !*terminal_printed {
                    let report = RunCommandReport {
                        schema_version: HEADLESS_SCHEMA_VERSION,
                        status: "failed",
                        session_id: Some(agent.session_id().to_string()),
                        provider: Some(provider.name().to_string()),
                        text: String::new(),
                        usage: Some(agent.last_usage().clone()),
                        error: Some(headless_error_object(&err)),
                        run_record: supervisor
                            .record_path()
                            .map(|path| path.display().to_string()),
                    };
                    if let Ok(json) = serde_json::to_string_pretty(&report) {
                        println!("{json}");
                        *terminal_printed = true;
                    }
                }
                return Err(err);
            }
        }
    }
}

pub(super) fn run_command_auto_poke_enabled() -> bool {
    std::env::var("ALPHACODE_RUN_AUTO_POKE")
        .ok()
        .map(|value| {
            let value = value.trim().to_ascii_lowercase();
            !matches!(value.as_str(), "0" | "false" | "off" | "no")
        })
        .unwrap_or_else(|| crate::config::config().features.auto_poke)
}

/// Whether headless `alphacode run` should load MCP servers from `~/.alphacode/mcp.json`.
/// Enabled by default; set `ALPHACODE_RUN_MCP=0` (or `false`/`off`/`no`) to skip MCP
/// registration for latency-sensitive scripting. (#390)
pub(super) fn run_command_mcp_enabled() -> bool {
    std::env::var("ALPHACODE_RUN_MCP")
        .ok()
        .map(|value| {
            let value = value.trim().to_ascii_lowercase();
            !matches!(value.as_str(), "0" | "false" | "off" | "no")
        })
        .unwrap_or(true)
}

/// Env var carrying the operator's engagement scope for `alphacode run`:
/// a comma-separated list of scope patterns in the scope gate's syntax
/// (hosts, `*.domain`, CIDRs, IP literals, URL prefixes). Declaring a
/// scope is what makes a target "user-directed" for a headless run —
/// most visibly, it is what lets the fetch guard's scope-gated loopback
/// allowance engage for an authorised localhost target instead of
/// refusing it as SSRF.
pub(super) const RUN_SCOPE_ENV: &str = "ALPHACODE_RUN_SCOPE";

pub(super) fn run_scope_policy_from_env() -> Option<crate::alphacode_security_core::ScopePolicy> {
    run_scope_policy_from_value(std::env::var(RUN_SCOPE_ENV).ok().as_deref())
}

/// Parse the operator's run-scope declaration. Returns `None` when the
/// variable is unset, blank, or carries no parseable pattern, so a
/// malformed declaration installs nothing and every guard keeps its
/// previous fail-closed behaviour.
pub(super) fn run_scope_policy_from_value(
    raw: Option<&str>,
) -> Option<crate::alphacode_security_core::ScopePolicy> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    let patterns: Vec<String> = raw
        .split(',')
        .map(|pattern| pattern.trim().to_string())
        .filter(|pattern| !pattern.is_empty())
        .collect();
    if patterns.is_empty() {
        return None;
    }
    let policy =
        crate::alphacode_security_core::ScopePolicy::from_lists(&patterns, &[], true, &[], 0, 0);
    if policy.in_scope.is_empty() {
        return None;
    }
    Some(policy)
}

/// Max time `alphacode run` waits for cold-cache MCP servers to register their
/// tools before running the single turn. Override with `ALPHACODE_RUN_MCP_WAIT_MS`
/// (0 disables the wait).
pub(super) fn run_command_mcp_cold_wait() -> std::time::Duration {
    let ms = std::env::var("ALPHACODE_RUN_MCP_WAIT_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(5000);
    std::time::Duration::from_millis(ms)
}

/// Returns the set of MCP servers configured for this run that have no usable
/// cached schema yet (cold cache). Advertise-early can only pre-register tools
/// for servers whose schemas are cached, so these are the servers whose tools
/// would otherwise miss the single-turn snapshot.
pub(super) fn cold_cache_mcp_servers() -> Vec<String> {
    let config = crate::mcp::McpConfig::load();
    if config.servers.is_empty() {
        return Vec::new();
    }
    let cache = crate::mcp::McpSchemaCache::load();
    config
        .servers
        .iter()
        .filter(|(name, cfg)| cache.tools_for(name, cfg).is_none())
        .map(|(name, _)| name.clone())
        .collect()
}

/// Bridge the cold-cache gap for `alphacode run`: if any configured MCP server has
/// no cached schema, briefly poll the registry until its `mcp__*` tools appear
/// (or the budget elapses) so the single turn's locked tool snapshot includes
/// them. Warm caches return immediately because `cold_cache_mcp_servers` is
/// empty. (#390)
pub(super) async fn wait_for_cold_cache_mcp_tools(registry: &crate::tool::Registry) {
    let cold_servers = cold_cache_mcp_servers();
    if cold_servers.is_empty() {
        return;
    }
    let budget = run_command_mcp_cold_wait();
    if budget.is_zero() {
        return;
    }
    crate::logging::info(&format!(
        "alphacode run: waiting up to {}ms for cold-cache MCP server(s) to register tools: {}",
        budget.as_millis(),
        cold_servers.join(", ")
    ));
    let deadline = std::time::Instant::now() + budget;
    loop {
        let names = registry.tool_names().await;
        let covered = cold_servers.iter().all(|server| {
            let prefix = format!("mcp__{}__", server);
            names.iter().any(|name| name.starts_with(&prefix))
        });
        if covered {
            crate::logging::info(
                "alphacode run: cold-cache MCP server(s) registered tools; proceeding",
            );
            return;
        }
        if std::time::Instant::now() >= deadline {
            crate::logging::warn(
                "alphacode run: timed out waiting for cold-cache MCP server(s); \
                 their tools may be missing from this run",
            );
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

pub(crate) fn parse_run_auto_poke_max_turns(value: Option<&str>) -> Option<usize> {
    match value {
        None => Some(DEFAULT_RUN_AUTO_POKE_MAX_TURNS),
        Some(raw) => match raw.trim().parse::<usize>() {
            // An explicit 0 is the deliberate opt-out: no turn cap (the
            // previous unbounded behaviour), chosen by the operator.
            Ok(0) => None,
            Ok(turns) => Some(turns),
            Err(_) => Some(DEFAULT_RUN_AUTO_POKE_MAX_TURNS),
        },
    }
}

pub(super) fn run_command_auto_poke_max_turns() -> Option<usize> {
    parse_run_auto_poke_max_turns(
        std::env::var("ALPHACODE_RUN_AUTO_POKE_MAX_TURNS")
            .ok()
            .as_deref(),
    )
}

pub(crate) fn run_command_auto_poke_limit_reached(
    turns_completed: usize,
    max_turns: Option<usize>,
) -> bool {
    max_turns
        .map(|max_turns| turns_completed >= max_turns)
        .unwrap_or(false)
}

pub(super) fn run_todos(session_id: &str) -> Vec<crate::todo::TodoItem> {
    crate::todo::load_todos(session_id).unwrap_or_default()
}

/// Build the deferred quality-check reminder for a headless run, consuming the
/// turn's observation log.
///
/// The log is cleared whether or not a reminder results, so one turn's points
/// cannot be raised again against the next turn's work. Returns `None` only when
/// the turn recorded nothing.
pub(super) fn take_run_gate_digest(session_id: &str, already_delivered: bool) -> Option<String> {
    if already_delivered {
        return None;
    }
    let observations = crate::todo::load_gate_observations(session_id).unwrap_or_default();
    if observations.is_empty() {
        return None;
    }
    let plan = crate::todo::load_plan(session_id).unwrap_or_default();
    let goals = crate::todo::load_goals(session_id).unwrap_or_default();
    let digest = crate::todo::build_gate_digest(&observations, &plan, &goals);
    let _ = crate::todo::clear_gate_observations(session_id);
    digest
}

/// Consume the observation log only once the turn has actually ended.
///
/// `take_run_gate_digest` clears the log, so calling it while todos are still
/// open would destroy the reminder: auto-poke iterates many times with open work
/// on a long run, and the incomplete-todo follow-up takes precedence, so the
/// digest string would be dropped on the floor with the log already emptied.
pub(super) fn take_run_gate_digest_if_turn_ended(
    session_id: &str,
    already_delivered: bool,
    todos: &[crate::todo::TodoItem],
) -> Option<String> {
    let work_remains = todos
        .iter()
        .any(|todo| todo.status != "completed" && todo.status != "cancelled");
    if work_remains {
        return None;
    }
    take_run_gate_digest(session_id, already_delivered)
}

pub(super) fn build_run_auto_poke_follow_up_from_todos(
    todos: &[crate::todo::TodoItem],
    confidence_spike_challenged: bool,
    gate_digest: Option<String>,
) -> Option<RunAutoPokeFollowUp> {
    let incomplete: Vec<_> = todos
        .iter()
        .filter(|todo| todo.status != "completed" && todo.status != "cancelled")
        .cloned()
        .collect();
    if !incomplete.is_empty() {
        return Some(RunAutoPokeFollowUp::Incomplete {
            count: incomplete.len(),
            message: build_run_poke_message(&incomplete),
        });
    }
    // Verify the weak points before judging completion confidence: the digest
    // may prompt work that changes those very assessments.
    if let Some(message) = gate_digest {
        return Some(RunAutoPokeFollowUp::GateDigest { message });
    }
    if !todos.is_empty()
        && let Some((message, confidence_spike_challenge)) =
            build_run_todo_validation_message(todos, !confidence_spike_challenged)
    {
        return Some(RunAutoPokeFollowUp::ConfidenceSummary {
            total_todos: todos.len(),
            message,
            confidence_spike_challenge,
        });
    }
    None
}

pub(super) fn build_run_poke_message(incomplete: &[crate::todo::TodoItem]) -> String {
    crate::todo::build_auto_poke_message(incomplete.len())
}

/// What a run loop should do with an incomplete-todo follow-up, decided
/// once here so the plain, capture and ndjson loops cannot drift apart.
pub(super) enum IncompletePokeAction {
    /// Stop: the incomplete set is not moving and the rotation poke
    /// already failed to move it.
    Futile,
    /// Stop: the turn budget is exhausted.
    LimitReached,
    /// Poke with the follow-up's own message.
    Poke,
    /// Poke with the rotation message: park the stuck line with a
    /// recorded reason and start the next unfinished item, instead of
    /// counting the same line toward termination.
    Rotate(String),
}

pub(super) fn incomplete_poke_action(
    state: &mut RunPokeState,
    todos: &[crate::todo::TodoItem],
    max_turns: Option<usize>,
) -> IncompletePokeAction {
    // Progress is judged on the todo state alone (completions grew or
    // the incomplete set shrank). Session token growth must not count:
    // every poke turn burns tokens, so it made futility unreachable.
    // A poke that will actually be sent spends from the shared
    // synthetic-continuation budget; a futile or over-budget stop
    // spends nothing.
    match state.poke_progress.record_incomplete_poke(todos) {
        RunPokeVerdict::Futile => IncompletePokeAction::Futile,
        RunPokeVerdict::Rotate => {
            if run_command_auto_poke_limit_reached(state.turns_completed, max_turns)
                || !state.spend_synthetic()
            {
                IncompletePokeAction::LimitReached
            } else {
                IncompletePokeAction::Rotate(crate::todo::build_run_rotation_poke_message(todos))
            }
        }
        RunPokeVerdict::KeepPoking => {
            if run_command_auto_poke_limit_reached(state.turns_completed, max_turns)
                || !state.spend_synthetic()
            {
                IncompletePokeAction::LimitReached
            } else {
                IncompletePokeAction::Poke
            }
        }
    }
}

/// Build the run-mode completion-confidence poke, if one is warranted.
///
/// Only a missing or genuinely low score (below the disclosed
/// `RUN_TODO_CONFIDENCE_THRESHOLD`) warrants it. A confidence *spike*
/// alone no longer forces a continuation in run mode: how fast a
/// self-assessment rose is advisory colour, not evidence the work is
/// wrong, and challenging it trapped honest final scores in a
/// re-verify loop (the spike classifier itself is unchanged for the
/// surfaces that only display it). The second return value is kept
/// for the follow-up shape and is always `false` now.
pub(crate) fn build_run_todo_validation_message(
    todos: &[crate::todo::TodoItem],
    _allow_confidence_spike_challenge: bool,
) -> Option<(String, bool)> {
    let completed: Vec<&crate::todo::TodoItem> = todos
        .iter()
        .filter(|todo| todo.status == "completed")
        .collect();
    if completed.is_empty() {
        return None;
    }

    let unvalidated: Vec<&&crate::todo::TodoItem> = completed
        .iter()
        .filter(|todo| {
            todo.completion_confidence
                .is_none_or(|score| score < RUN_TODO_CONFIDENCE_THRESHOLD)
        })
        .collect();
    if unvalidated.is_empty() {
        // Nothing actionable: completing the loop with a generic summary just
        // spends tokens on "all good" theater, so send nothing and end the run.
        return None;
    }

    crate::telemetry::record_todo_gate(crate::telemetry::TodoGateKind::Completion);
    // Name the exact todos whose completion is unvalidated. The
    // bare generic nudge let a benchmark hunt declare COMPLETED at
    // 4.2% coverage: nothing said *which* claims were unproven, so the
    // agent re-asserted confidence instead of checking evidence. The
    // pushback lists each unvalidated completion with its recorded
    // confidence, and requires the reconciliation the gate exists for
    // — evidence for the claim, or the todo reopens; observations
    // recorded during the work must be filed or explicitly
    // dispositioned, never dropped. The bar and the poke cap are
    // disclosed so an honest score is a legitimate exit, not a trap:
    // at or above the threshold counts as validated, and after the
    // capped number of checks the run ends either way.
    let mut message = crate::todo::TODO_COMPLETION_CONTINUATION_MESSAGE.to_string();
    message.push_str(&format!(
        "\nFor this run, completion_confidence at or above {RUN_TODO_CONFIDENCE_THRESHOLD} \
         counts as validated; keep an honest score rather than inflating it. This check \
         runs at most {MAX_RUN_CONFIDENCE_POKES} times per request, then the run ends \
         with whatever state is recorded."
    ));
    message.push_str(
        "\nUnvalidated completions — check each against concrete evidence \
         before this work counts as done:",
    );
    for todo in unvalidated.iter().take(8) {
        let confidence = match todo.completion_confidence {
            Some(score) => format!("completion_confidence {score}"),
            None => "no completion_confidence recorded".to_string(),
        };
        let content: String = todo.content.chars().take(140).collect();
        message.push_str(&format!("\n- \"{content}\" ({confidence})"));
    }
    if unvalidated.len() > 8 {
        message.push_str(&format!("\n- …and {} more", unvalidated.len() - 8));
    }
    message.push_str(
        "\nFor each: cite the evidence that proves it, or reopen it and do the \
         work. Anything you observed but never filed as a deliverable must be \
         filed or explicitly dispositioned with a reason.",
    );
    Some((message, false))
}

pub(super) async fn run_single_message_command_plain_with_auto_poke(
    agent: &mut crate::agent::Agent,
    supervisor: &mut super::run_supervisor::RunSupervisor,
    message: &str,
    poke_state: &mut RunPokeState,
) -> Result<()> {
    let mut next_message = message.to_string();
    let max_turns = run_command_auto_poke_max_turns();
    loop {
        supervisor
            .supervised_turn(agent.run_once(&next_message))
            .await?;
        poke_state.turns_completed += 1;
        if !run_command_auto_poke_enabled() {
            break;
        }
        let todos = run_todos(agent.session_id());
        let gate_digest = take_run_gate_digest_if_turn_ended(
            agent.session_id(),
            poke_state.gate_digest_delivered,
            &todos,
        );
        let follow_up = build_run_auto_poke_follow_up_from_todos(
            &todos,
            poke_state.confidence_spike_challenged,
            gate_digest,
        );
        if !matches!(follow_up, Some(RunAutoPokeFollowUp::Incomplete { .. })) {
            poke_state.poke_progress.reset();
        }
        match follow_up {
            Some(RunAutoPokeFollowUp::GateDigest { message }) => {
                if !poke_state.spend_synthetic() {
                    eprintln!(
                        "PARTIAL — synthetic-continuation budget spent; some quality-review points are still open."
                    );
                    break;
                }
                poke_state.gate_digest_delivered = true;
                next_message = message;
                eprintln!(
                    "We asked the agent to double-check this turn's weak points. Set ALPHACODE_RUN_AUTO_POKE=0 to disable."
                );
                continue;
            }
            Some(RunAutoPokeFollowUp::ConfidenceSummary {
                message,
                confidence_spike_challenge,
                ..
            }) => {
                // Hard cap per user request, shared across stall
                // resumes: after it, the run ends with the recorded
                // confidence state labelled partial instead of
                // re-asking until the score inflates.
                if !poke_state.spend_confidence_poke() {
                    eprintln!(
                        "PARTIAL — completion-confidence check budget spent ({MAX_RUN_CONFIDENCE_POKES} per request); ending with the recorded confidence state."
                    );
                    break;
                }
                poke_state.confidence_spike_challenged |= confidence_spike_challenge;
                next_message = message;
                eprintln!(
                    "Todos are done. Asking the agent for a final confidence check. Set ALPHACODE_RUN_AUTO_POKE=0 to disable."
                );
                continue;
            }
            Some(RunAutoPokeFollowUp::Incomplete { count, message }) => {
                match incomplete_poke_action(poke_state, &todos, max_turns) {
                    IncompletePokeAction::Futile => {
                        eprintln!(
                            "PARTIAL — stopped poking: the incomplete todo list has not changed across {MAX_RUN_AUTO_POKE_NO_PROGRESS_POKES} consecutive pokes, and rotating to the next unfinished item did not move it either; {} todo(s) are still unfinished.",
                            count
                        );
                        break;
                    }
                    IncompletePokeAction::LimitReached => {
                        eprintln!(
                            "PARTIAL — continuation budget spent; {} todo(s) are still unfinished.",
                            count
                        );
                        break;
                    }
                    IncompletePokeAction::Rotate(rotation) => {
                        next_message = rotation;
                        eprintln!(
                            "The incomplete todo list is not moving; we rotated the agent to the next unfinished item instead of stopping. {} todo(s) are still unfinished.",
                            count
                        );
                    }
                    IncompletePokeAction::Poke => {
                        next_message = message;
                        eprintln!(
                            "{} incomplete todo(s). We poked the agent for you. Set ALPHACODE_RUN_AUTO_POKE=0 to disable.",
                            count
                        );
                    }
                }
            }
            None => break,
        }
    }
    Ok(())
}

pub(super) async fn run_single_message_command_capture_with_auto_poke(
    agent: &mut crate::agent::Agent,
    supervisor: &mut super::run_supervisor::RunSupervisor,
    message: &str,
    poke_state: &mut RunPokeState,
) -> Result<String> {
    let mut next_message = message.to_string();
    let max_turns = run_command_auto_poke_max_turns();
    let mut outputs = Vec::new();
    loop {
        outputs.push(
            supervisor
                .supervised_turn(agent.run_once_capture(&next_message))
                .await?,
        );
        poke_state.turns_completed += 1;
        if !run_command_auto_poke_enabled() {
            break;
        }
        let todos = run_todos(agent.session_id());
        let gate_digest = take_run_gate_digest_if_turn_ended(
            agent.session_id(),
            poke_state.gate_digest_delivered,
            &todos,
        );
        let follow_up = build_run_auto_poke_follow_up_from_todos(
            &todos,
            poke_state.confidence_spike_challenged,
            gate_digest,
        );
        if !matches!(follow_up, Some(RunAutoPokeFollowUp::Incomplete { .. })) {
            poke_state.poke_progress.reset();
        }
        match follow_up {
            Some(RunAutoPokeFollowUp::GateDigest { message }) => {
                if !poke_state.spend_synthetic() {
                    eprintln!(
                        "PARTIAL — synthetic-continuation budget spent; some quality-review points are still open."
                    );
                    break;
                }
                poke_state.gate_digest_delivered = true;
                next_message = message;
                eprintln!(
                    "We asked the agent to double-check this turn's weak points. Set ALPHACODE_RUN_AUTO_POKE=0 to disable."
                );
                continue;
            }
            Some(RunAutoPokeFollowUp::ConfidenceSummary {
                message,
                confidence_spike_challenge,
                ..
            }) => {
                if !poke_state.spend_confidence_poke() {
                    outputs.push(format!(
                        "PARTIAL — completion-confidence check budget spent ({MAX_RUN_CONFIDENCE_POKES} per request); ending with the recorded confidence state."
                    ));
                    break;
                }
                poke_state.confidence_spike_challenged |= confidence_spike_challenge;
                next_message = message;
                continue;
            }
            Some(RunAutoPokeFollowUp::Incomplete { count, message }) => {
                match incomplete_poke_action(poke_state, &todos, max_turns) {
                    IncompletePokeAction::Futile => {
                        outputs.push(format!(
                            "PARTIAL — stopped poking: the incomplete todo list has not changed across {MAX_RUN_AUTO_POKE_NO_PROGRESS_POKES} consecutive pokes, and rotating to the next unfinished item did not move it either; {} todo(s) are still unfinished.",
                            count
                        ));
                        break;
                    }
                    IncompletePokeAction::LimitReached => {
                        outputs.push(format!(
                            "PARTIAL — continuation budget spent; {} todo(s) are still unfinished.",
                            count
                        ));
                        break;
                    }
                    IncompletePokeAction::Rotate(rotation) => {
                        outputs.push(format!(
                            "The incomplete todo list is not moving; we rotated the agent to the next unfinished item instead of stopping. {} todo(s) are still unfinished.",
                            count
                        ));
                        next_message = rotation;
                    }
                    IncompletePokeAction::Poke => {
                        next_message = message;
                    }
                }
            }
            None => break,
        }
    }
    Ok(outputs.join("\n\n"))
}

pub(super) fn restore_agent_session_if_requested(
    agent: &mut crate::agent::Agent,
    resume_session: Option<&str>,
) -> Result<()> {
    if let Some(session_id) = resume_session {
        agent.restore_session(session_id)?;
    }
    Ok(())
}

pub(super) async fn run_single_message_command_ndjson(
    agent: &mut crate::agent::Agent,
    supervisor: &mut super::run_supervisor::RunSupervisor,
    provider: std::sync::Arc<dyn crate::provider::Provider>,
    message: &str,
    poke_state: &mut RunPokeState,
    terminal_printed: &mut bool,
) -> Result<()> {
    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel();
    let session_id = agent.session_id().to_string();
    let mut stdout = std::io::stdout().lock();
    let mut state = NdjsonRunState {
        session_id: Some(session_id.clone()),
        ..NdjsonRunState::default()
    };
    write_json_line(
        &mut stdout,
        &serde_json::json!({
            "type": "start",
            "schema_version": HEADLESS_SCHEMA_VERSION,
            "session_id": session_id,
            "provider": provider.name(),
        }),
    )?;

    let max_turns = run_command_auto_poke_max_turns();
    let mut next_message = message.to_string();
    let mut result: Result<()> = Ok(());
    loop {
        let turn_result = {
            let mut run_future = std::pin::pin!(agent.run_once_streaming_mpsc(
                &next_message,
                Vec::new(),
                None,
                event_tx.clone(),
            ));
            let mut run_result: Option<Result<()>> = None;
            // Stall supervision rides the same select loop: on each tick
            // the progress probe runs, and a stall resolves the turn as
            // an error (dropping the turn future) instead of hanging.
            let watch = supervisor.begin_watch();
            let mut ticker = tokio::time::interval(watch.poll_interval());
            let mut watch = Some(watch);
            loop {
                tokio::select! {
                    result = &mut run_future, if run_result.is_none() => {
                        run_result = Some(result);
                    }
                    event = event_rx.recv() => {
                        match event {
                            Some(event) => emit_ndjson_event(&mut stdout, &mut state, event)?,
                            None => break,
                        }
                    }
                    _ = ticker.tick(), if run_result.is_none() => {
                        // `watch` is still `Some` here: the select arm's
                        // guard requires `run_result.is_none()`, and the
                        // only place that clears `watch` also sets
                        // `run_result`. Take the report out first so the
                        // borrow ends before `watch` is taken, and let a
                        // future reordering degrade to a no-op instead of
                        // a panic.
                        if let Some(report) = watch.as_mut().and_then(|watch| watch.check())
                            && let Some(watch) = watch.take()
                        {
                            run_result = Some(Err(watch.into_stall_error(report)));
                        }
                    }
                }
                if run_result.is_some() {
                    while let Ok(event) = event_rx.try_recv() {
                        emit_ndjson_event(&mut stdout, &mut state, event)?;
                    }
                    break;
                }
            }
            run_result.unwrap_or(Ok(()))
        };

        if let Err(err) = turn_result {
            result = Err(err);
            break;
        }
        poke_state.turns_completed += 1;
        if !run_command_auto_poke_enabled() {
            break;
        }
        let todos = run_todos(&session_id);
        let gate_digest = take_run_gate_digest_if_turn_ended(
            agent.session_id(),
            poke_state.gate_digest_delivered,
            &todos,
        );
        let follow_up = build_run_auto_poke_follow_up_from_todos(
            &todos,
            poke_state.confidence_spike_challenged,
            gate_digest,
        );
        if !matches!(follow_up, Some(RunAutoPokeFollowUp::Incomplete { .. })) {
            poke_state.poke_progress.reset();
        }
        match follow_up {
            Some(RunAutoPokeFollowUp::GateDigest { message }) => {
                if !poke_state.spend_synthetic() {
                    eprintln!(
                        "PARTIAL — synthetic-continuation budget spent; some quality-review points are still open."
                    );
                    break;
                }
                poke_state.gate_digest_delivered = true;
                next_message = message;
                eprintln!(
                    "We asked the agent to double-check this turn's weak points. Set ALPHACODE_RUN_AUTO_POKE=0 to disable."
                );
                continue;
            }
            Some(RunAutoPokeFollowUp::ConfidenceSummary {
                total_todos,
                message,
                confidence_spike_challenge,
            }) => {
                if !poke_state.spend_confidence_poke() {
                    write_json_line(
                        &mut stdout,
                        &serde_json::json!({
                            "type": "auto_poke_stopped",
                            "session_id": session_id,
                            "completion_confidence_needs_validation": true,
                            "partial": true,
                            "reason": "confidence_budget_spent",
                        }),
                    )?;
                    break;
                }
                poke_state.confidence_spike_challenged |= confidence_spike_challenge;
                next_message = message;
                write_json_line(
                    &mut stdout,
                    &serde_json::json!({
                        "type": "auto_poke_confidence_summary",
                        "session_id": session_id,
                        "todos": total_todos,
                        "confidence_spike_challenge": confidence_spike_challenge,
                        "message": next_message,
                    }),
                )?;
                continue;
            }
            Some(RunAutoPokeFollowUp::Incomplete { count, message }) => {
                match incomplete_poke_action(poke_state, &todos, max_turns) {
                    IncompletePokeAction::Futile => {
                        write_json_line(
                            &mut stdout,
                            &serde_json::json!({
                                "type": "auto_poke_stopped",
                                "session_id": session_id,
                                "incomplete_todos": count,
                                "partial": true,
                                "reason": "no_progress",
                            }),
                        )?;
                        break;
                    }
                    IncompletePokeAction::LimitReached => {
                        write_json_line(
                            &mut stdout,
                            &serde_json::json!({
                                "type": "auto_poke_stopped",
                                "session_id": session_id,
                                "incomplete_todos": count,
                                "partial": true,
                                "reason": "continuation_budget_spent",
                                "max_turns": max_turns,
                            }),
                        )?;
                        break;
                    }
                    IncompletePokeAction::Rotate(rotation) => {
                        next_message = rotation;
                        write_json_line(
                            &mut stdout,
                            &serde_json::json!({
                                "type": "auto_poke",
                                "session_id": session_id,
                                "incomplete_todos": count,
                                "rotated": true,
                                "message": next_message,
                            }),
                        )?;
                    }
                    IncompletePokeAction::Poke => {
                        next_message = message;
                        write_json_line(
                            &mut stdout,
                            &serde_json::json!({
                                "type": "auto_poke",
                                "session_id": session_id,
                                "incomplete_todos": count,
                                "message": next_message,
                            }),
                        )?;
                    }
                }
            }
            None => break,
        }
    }

    match result {
        Ok(()) => {
            write_json_line(
                &mut stdout,
                &serde_json::json!({
                    "type": "done",
                    "schema_version": HEADLESS_SCHEMA_VERSION,
                    "status": "completed",
                    "error": null,
                    "session_id": session_id,
                    "provider": provider.name(),
                    "text": state.text,
                    "usage": state.usage,
                    "upstream_provider": state.upstream_provider,
                    "connection_type": state.connection_type,
                    "connection_phase": state.connection_phase,
                    "status_detail": state.status_detail,
                }),
            )?;
            *terminal_printed = true;
            Ok(())
        }
        Err(err) => {
            let error = headless_error_object(&err);
            write_json_line(
                &mut stdout,
                &serde_json::json!({
                    "type": "error",
                    "schema_version": HEADLESS_SCHEMA_VERSION,
                    "status": "failed",
                    "session_id": session_id,
                    "provider": provider.name(),
                    "message": error.message,
                    "error": error,
                }),
            )?;
            *terminal_printed = true;
            Err(err)
        }
    }
}

pub(super) fn emit_ndjson_event(
    stdout: &mut impl Write,
    state: &mut NdjsonRunState,
    event: crate::protocol::ServerEvent,
) -> Result<()> {
    use crate::protocol::ServerEvent;

    match event {
        ServerEvent::TextDelta { text } => {
            state.text.push_str(&text);
            write_json_line(
                stdout,
                &serde_json::json!({ "type": "text_delta", "text": text }),
            )
        }
        ServerEvent::TextReplace { text } => {
            state.text = text.clone();
            write_json_line(
                stdout,
                &serde_json::json!({ "type": "text_replace", "text": text }),
            )
        }
        ServerEvent::ToolStart { id, name } => write_json_line(
            stdout,
            &serde_json::json!({ "type": "tool_start", "id": id, "name": name }),
        ),
        ServerEvent::ToolInput { delta } => write_json_line(
            stdout,
            &serde_json::json!({ "type": "tool_input", "delta": delta }),
        ),
        ServerEvent::ToolExec { id, name } => write_json_line(
            stdout,
            &serde_json::json!({ "type": "tool_exec", "id": id, "name": name }),
        ),
        ServerEvent::ToolDone {
            id,
            name,
            output,
            error,
            ..
        } => write_json_line(
            stdout,
            &serde_json::json!({
                "type": "tool_done",
                "id": id,
                "name": name,
                "output": output,
                "error": error,
            }),
        ),
        ServerEvent::TokenUsage {
            input,
            output,
            cache_read_input,
            cache_creation_input,
        } => {
            state.usage = crate::agent::TokenUsage {
                input_tokens: input,
                output_tokens: output,
                cache_read_input_tokens: cache_read_input,
                cache_creation_input_tokens: cache_creation_input,
            };
            write_json_line(
                stdout,
                &serde_json::json!({
                    "type": "tokens",
                    "input": input,
                    "output": output,
                    "cache_read_input": cache_read_input,
                    "cache_creation_input": cache_creation_input,
                }),
            )
        }
        ServerEvent::ConnectionType { connection } => {
            state.connection_type = Some(connection.clone());
            write_json_line(
                stdout,
                &serde_json::json!({ "type": "connection_type", "connection": connection }),
            )
        }
        ServerEvent::ConnectionPhase { phase } => {
            state.connection_phase = Some(phase.clone());
            write_json_line(
                stdout,
                &serde_json::json!({ "type": "connection_phase", "phase": phase }),
            )
        }
        ServerEvent::StatusDetail { detail } => {
            state.status_detail = Some(detail.clone());
            write_json_line(
                stdout,
                &serde_json::json!({ "type": "status_detail", "detail": detail }),
            )
        }
        ServerEvent::MessageEnd { stop_reason } => write_json_line(
            stdout,
            &serde_json::json!({ "type": "message_end", "stop_reason": stop_reason }),
        ),
        ServerEvent::UpstreamProvider { provider } => {
            state.upstream_provider = Some(provider.clone());
            write_json_line(
                stdout,
                &serde_json::json!({ "type": "upstream_provider", "provider": provider }),
            )
        }
        ServerEvent::SessionId { session_id } => {
            state.session_id = Some(session_id.clone());
            write_json_line(
                stdout,
                &serde_json::json!({ "type": "session", "session_id": session_id }),
            )
        }
        ServerEvent::Compaction {
            trigger,
            pre_tokens,
            messages_dropped,
            post_tokens,
            tokens_saved,
            duration_ms,
            messages_compacted,
            summary_chars,
            active_messages,
        } => write_json_line(
            stdout,
            &serde_json::json!({
                "type": "compaction",
                "trigger": trigger,
                "pre_tokens": pre_tokens,
                "messages_dropped": messages_dropped,
                "post_tokens": post_tokens,
                "tokens_saved": tokens_saved,
                "duration_ms": duration_ms,
                "messages_compacted": messages_compacted,
                "summary_chars": summary_chars,
                "active_messages": active_messages,
            }),
        ),
        ServerEvent::MemoryInjected {
            count,
            prompt_chars,
            computed_age_ms,
            ..
        } => write_json_line(
            stdout,
            &serde_json::json!({
                "type": "memory_injected",
                "count": count,
                "prompt_chars": prompt_chars,
                "computed_age_ms": computed_age_ms,
            }),
        ),
        ServerEvent::Interrupted => {
            write_json_line(stdout, &serde_json::json!({ "type": "interrupted" }))
        }
        ServerEvent::SoftInterruptInjected {
            content,
            display_role,
            point,
            tools_skipped,
        } => write_json_line(
            stdout,
            &serde_json::json!({
                "type": "soft_interrupt_injected",
                "content": content,
                "display_role": display_role,
                "point": point,
                "tools_skipped": tools_skipped,
            }),
        ),
        ServerEvent::BatchProgress { progress } => write_json_line(
            stdout,
            &serde_json::json!({ "type": "batch_progress", "progress": progress }),
        ),
        ServerEvent::Error {
            message,
            retry_after_secs,
            ..
        } => write_json_line(
            stdout,
            &serde_json::json!({
                "type": "error",
                "message": message,
                "retry_after_secs": retry_after_secs,
            }),
        ),
        ServerEvent::Ack { .. } | ServerEvent::Done { .. } | ServerEvent::Pong { .. } => Ok(()),
        _ => Ok(()),
    }
}

pub(super) fn write_json_line(stdout: &mut impl Write, value: &impl Serialize) -> Result<()> {
    serde_json::to_writer(&mut *stdout, value)?;
    stdout.write_all(b"\n")?;
    stdout.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headless_report_shape_is_stable_on_success_and_failure() {
        let ok = RunCommandReport {
            schema_version: HEADLESS_SCHEMA_VERSION,
            status: "completed",
            session_id: Some("s-1".into()),
            provider: Some("p".into()),
            text: "done".into(),
            usage: None,
            error: None,
            run_record: None,
        };
        let failed = RunCommandReport {
            schema_version: HEADLESS_SCHEMA_VERSION,
            status: "failed",
            session_id: None,
            provider: None,
            text: String::new(),
            usage: None,
            error: Some(headless_error_object(&anyhow::anyhow!("boom"))),
            run_record: None,
        };
        let ok = serde_json::to_value(&ok).unwrap();
        let failed = serde_json::to_value(&failed).unwrap();
        // Same keys both ways (run_record is the one documented
        // omission); a parser needs exactly one shape.
        let mut ok_keys: Vec<&str> = ok.as_object().unwrap().keys().map(String::as_str).collect();
        let mut failed_keys: Vec<&str> = failed
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        ok_keys.sort_unstable();
        failed_keys.sort_unstable();
        assert_eq!(ok_keys, failed_keys);
        assert_eq!(ok["schema_version"], 1);
        assert_eq!(ok["status"], "completed");
        assert!(ok["error"].is_null());
        assert_eq!(failed["status"], "failed");
        assert_eq!(failed["error"]["code"], "run_failed");
        assert_eq!(failed["error"]["message"], "boom");
        assert_eq!(failed["error"]["retryable"], false);
        assert!(failed["session_id"].is_null());
    }

    #[test]
    fn run_scope_policy_requires_a_parseable_pattern() {
        // Unset, blank, and separator-only declarations install nothing:
        // the run keeps the previous fail-closed behaviour.
        assert!(run_scope_policy_from_value(None).is_none());
        assert!(run_scope_policy_from_value(Some("")).is_none());
        assert!(run_scope_policy_from_value(Some("  , ,")).is_none());
    }

    #[test]
    fn run_scope_policy_authorises_the_declared_loopback_target() {
        // The W-005 shape: the operator directs a headless run at a
        // local target. The parsed policy must make the scope gate
        // allow that target (which is what engages the fetch guard's
        // loopback allowance) — and nothing beyond it.
        let policy = run_scope_policy_from_value(Some("127.0.0.1, localhost"))
            .expect("loopback declaration parses");
        assert!(policy.fail_closed);
        assert!(matches!(
            crate::alphacode_security_core::scope_gate::decide(
                &policy,
                "http://127.0.0.1:8080/login"
            ),
            crate::alphacode_security_core::scope_gate::ScopeDecision::Allowed { .. }
        ));
        assert!(matches!(
            crate::alphacode_security_core::scope_gate::decide(&policy, "http://localhost:8080/"),
            crate::alphacode_security_core::scope_gate::ScopeDecision::Allowed { .. }
        ));
        // Fail-closed for everything the operator did not declare,
        // including other private addresses: the declaration is an
        // allowlist, not a private-range pass.
        assert!(!matches!(
            crate::alphacode_security_core::scope_gate::decide(&policy, "http://192.168.1.10/"),
            crate::alphacode_security_core::scope_gate::ScopeDecision::Allowed { .. }
        ));
        assert!(!matches!(
            crate::alphacode_security_core::scope_gate::decide(&policy, "https://example.com/"),
            crate::alphacode_security_core::scope_gate::ScopeDecision::Allowed { .. }
        ));
    }
}
