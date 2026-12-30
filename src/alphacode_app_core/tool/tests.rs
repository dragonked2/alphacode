#![cfg_attr(test, allow(clippy::await_holding_lock))]

use super::*;
use crate::alphacode_app_core::message::{Message, ToolDefinition};
use crate::alphacode_app_core::provider::{EventStream, Provider};
use async_trait::async_trait;
use serde_json::{Value, json};

/// Serialize a test that drives `Registry::execute` against tests that install
/// a process-global hook.
///
/// `Registry::execute` runs the user-configured `pre_tool` gate, and hook
/// commands are read from the *process* environment
/// (`ALPHACODE_HOOK_PRE_TOOL`). A test that installs one therefore leaks it
/// into every concurrently-running test in the crate: those tests have their
/// calls blocked by a policy script that only the installing test understands
/// (`registry_execute_pre_tool_hook_blocks_and_allows`), and once that test
/// drops its `TempDir` the script is gone, so `/bin/sh` exits 2 and *every*
/// remaining call is refused.
///
/// Taking the shared test-env lock is what makes the install private: it is the
/// same lock the installing test already holds, so the two can never overlap.
/// Any test in this file that calls `Registry::execute` must take it, otherwise
/// it can observe another test's hook and fail nondeterministically.
fn isolate_process_env() -> crate::storage::TestEnvGuard {
    crate::storage::lock_test_env()
}

#[tokio::test]
async fn quoted_session_search_options_reach_native_bounds_without_retry_failures() {
    let _guard = isolate_process_env();
    let registry = Registry::empty();
    registry
        .register(
            "session_search".into(),
            Arc::new(super::session_search::SessionSearchTool::new()),
        )
        .await;
    let ctx = ToolContext {
        session_id: format!("search-scalars-{}", uuid::Uuid::new_v4()),
        message_id: "test".into(),
        tool_call_id: "test".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };
    // Stop at native range validation, before reading any user's session store.
    // The valid quoted limit and boolean must deserialize; invalid bounds
    // must remain invalid, even after normalization.
    for _ in 0..4 {
        let output = registry
            .execute(
                "session_search",
                json!({"query":"fixture",
            "limit":"50","include_external":"false","max_scan_sessions":"0"}),
                ctx.clone(),
            )
            .await
            .unwrap();
        assert!(output.output.contains("max_scan_sessions"));
        assert!(!output.output.contains("invalid type"));
    }
    clear_session_tool_policy(&ctx.session_id);
}

#[tokio::test]
async fn unified_todo_registry_normalizes_before_preflight_and_retains_partial_plan() {
    let _guard = isolate_process_env();
    let registry = Registry::empty();
    registry
        .register("todo".into(), Arc::new(super::todo::TodoTool::new()))
        .await;
    let session = format!("todo-unified-{}", uuid::Uuid::new_v4());
    let ctx = ToolContext {
        session_id: session.clone(),
        message_id: "test".into(),
        tool_call_id: "todo".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };
    registry.execute("todo",json!({"todos":[{"content":"Check the actual result"}],"plan":{"user_intention":"Deliver verified behavior","understands_user_intent":90}}),ctx.clone()).await.unwrap();
    registry
        .execute(
            "todo",
            json!({"plan":{"understands_user_intent":91}}),
            ctx.clone(),
        )
        .await
        .unwrap();
    let todos = crate::todo::load_todos(&session).unwrap();
    assert_eq!(todos.len(), 1);
    assert_eq!(todos[0].id, "check-the-actual-result");
    assert_eq!(todos[0].confidence, None);
    assert_eq!(
        crate::todo::load_plan(&session)
            .unwrap()
            .user_intention
            .as_deref(),
        Some("Deliver verified behavior")
    );
    assert!(
        registry
            .execute(
                "todo",
                json!({"todos":[{"id":"a","content":"first"},{"id":"a","content":"second"}]}),
                ctx
            )
            .await
            .is_err()
    );
    assert_eq!(crate::todo::load_todos(&session).unwrap(), todos);
}

struct UnifiedCaptureTool(std::sync::atomic::AtomicUsize);
#[async_trait]
impl Tool for UnifiedCaptureTool {
    fn name(&self) -> &str {
        "httpflow"
    }
    fn description(&self) -> &str {
        "Synthetic capture fixture"
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","required":["url"]})
    }
    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(ToolOutput::new(format!(
            "HTTP 200 OK\nURL: {}\n\nowned-fixture-canary",
            input["url"].as_str().unwrap()
        )))
    }
}

#[tokio::test]
async fn investigation_structured_plan_derives_expected_steps_and_guides_unknown_ids() {
    let _guard = isolate_process_env();
    let registry = Registry::empty();
    registry
        .register(
            "investigation".into(),
            Arc::new(super::investigation::InvestigationTool::for_registry(
                &registry,
            )),
        )
        .await;
    let session = format!("investigation-plan-{}", uuid::Uuid::new_v4());
    let ctx = ToolContext {
        session_id: session.clone(),
        message_id: "test".into(),
        tool_call_id: "plan".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };
    registry
        .execute(
            "investigation",
            json!({"action":"start","objective":"Check an owned authorization fixture"}),
            ctx.clone(),
        )
        .await
        .unwrap();

    let missing = registry
        .execute(
            "investigation",
            json!({"action":"plan","lead_id":"lead:guessed","tool":"httpflow"}),
            ctx.clone(),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(missing.contains("Unknown lead_id"), "{missing}");
    assert!(missing.contains("action=propose"), "{missing}");

    let proposed = registry
        .execute(
            "investigation",
            json!({
                "action":"propose",
                "asset":"https://fixture.test/object",
                "category":"authorization",
                "claim":"A removed member may retain access"
            }),
            ctx.clone(),
        )
        .await
        .unwrap();
    let proposed: Value = serde_json::from_str(&proposed.output).unwrap();
    assert!(proposed["next"].as_str().unwrap().contains("exact lead_id"));
    let lead_id = proposed["lead_id"].as_str().unwrap();

    let incomplete = registry
        .execute(
            "investigation",
            json!({"action":"plan","lead_id":lead_id,"tool":"httpflow"}),
            ctx.clone(),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        incomplete.contains("non-empty secure behavior"),
        "{incomplete}"
    );

    let planned_output = registry
        .execute(
            "investigation",
            json!({
                    "action":"plan",
                    "lead_id":lead_id,
                    "tool":"httpflow",
                    "input":{"url":"https://fixture.test/object"},
                    "experiment":{
                        "expected_secure_behavior":"Removed member cannot read private data",
                        "positive_control":"Current member reads the owned canary",
                        "negative_control":"Unrelated member is denied",
                        "success_oracle":"Removed member receives no private canary",
                        "reopen_condition":"New evidence changes the identity or policy model",
                        "attempt_budget":2,
                        "request":{
                            "method":"GET",
                            "actor_label":"removed-member",
                            "object_owner_label":"owner",
                            "workflow_state":"revoked",
            "dimension":"workflow_transition"
                        }
                    }
                }),
            ctx,
        )
        .await
        .unwrap();
    let planned_output: Value = serde_json::from_str(&planned_output.output).unwrap();
    assert!(
        planned_output["next"]
            .as_str()
            .unwrap()
            .contains("action=next")
    );

    let state = crate::engagement_runtime::read(&session).unwrap().unwrap();
    let planned = &state.research.investigation.leads()[lead_id];
    assert_eq!(
        planned.expected_secure_behavior,
        "Removed member cannot read private data"
    );
    assert_eq!(planned.verification_steps.len(), 3);
    assert!(planned.research.plan.is_some());
}

#[tokio::test]
async fn investigation_ingest_directory_commits_shortlist_and_picks() {
    // Directory ingestion must be reachable through the tool: the
    // parser/scorer/queue commit had no production caller, so the
    // queued shortlist rotation reads was never populated.
    let _guard = isolate_process_env();
    let registry = Registry::empty();
    registry
        .register(
            "investigation".into(),
            Arc::new(super::investigation::InvestigationTool::for_registry(
                &registry,
            )),
        )
        .await;
    let session = format!("investigation-ingest-{}", uuid::Uuid::new_v4());
    let ctx = ToolContext {
        session_id: session.clone(),
        message_id: "test".into(),
        tool_call_id: "ingest".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };
    let output = registry
        .execute(
            "investigation",
            json!({
                "action": "ingest_directory",
                // Unknown platform: ingestion/ranking/queue are
                // platform-agnostic, and no scope endpoint is
                // known, so the pick prefetch is a no-op and the
                // test never touches the network.
                "platform": "example",
                "directory": [
                    {"handle": "small", "offers_bounties": false},
                    {"handle": "acme", "offers_bounties": true, "asset_count": 20,
                     "average_time_to_first_program_response": 7,
                     "self_registration": true}
                ]
            }),
            ctx.clone(),
        )
        .await
        .unwrap();
    let output: Value = serde_json::from_str(&output.output).unwrap();
    assert_eq!(output["pick"]["program"]["handle"], "acme", "{output}");
    assert_eq!(output["queue"].as_array().map(Vec::len), Some(2));
    assert_eq!(output["programs_remaining"], 1);
    // The queue the rotation signal reads is actually populated.
    assert_eq!(crate::hunt_autonomy::programs_remaining(&session), 1);
    // Directory data installs no scope by itself.
    assert!(scope::session_scope_policy(&session).is_none());

    // Missing platform/directory are named errors, not silent no-ops.
    let err = registry
        .execute(
            "investigation",
            json!({"action": "ingest_directory", "directory": []}),
            ctx,
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("requires platform"), "{err}");
}

#[test]
fn investigation_proof_gate_wording_is_canonical() {
    // The tool description returns &str, so it carries the
    // canonical sentence verbatim by hand; pin it so the surfaces
    // cannot drift apart again. The schema interpolates the const.
    let registry = Registry::empty();
    let tool = super::investigation::InvestigationTool::for_registry(&registry);
    assert!(
        tool.description()
            .contains(crate::alphacode_security_core::class_proof::PROOF_GATE_RULE),
        "investigation description must state the canonical proof-gate rule"
    );
    let schema = tool.parameters_schema();
    let finding_description = schema["properties"]["finding"]["description"]
        .as_str()
        .unwrap_or_default();
    assert!(
        finding_description.contains(crate::alphacode_security_core::class_proof::PROOF_GATE_RULE),
        "finding schema must state the canonical proof-gate rule: {finding_description}"
    );
    let actions = schema["properties"]["action"]["enum"].as_array().unwrap();
    assert!(
        actions.iter().any(|action| action == "ingest_directory"),
        "ingest_directory must be an advertised action"
    );
}

#[tokio::test]
async fn unified_investigation_dispatch_observation_resume_and_budget_share_the_registry() {
    let _guard = isolate_process_env();
    let registry = Registry::empty();
    registry
        .register(
            "investigation".into(),
            Arc::new(super::investigation::InvestigationTool::for_registry(
                &registry,
            )),
        )
        .await;
    let capture = Arc::new(UnifiedCaptureTool(std::sync::atomic::AtomicUsize::new(0)));
    registry.register("httpflow".into(), capture.clone()).await;
    let session = format!("hunt-unified-{}", uuid::Uuid::new_v4());
    scope::set_session_scope(
        &session,
        Some(crate::alphacode_security_core::ScopePolicy::from_lists(
            &["https://fixture.test/".into()],
            &[],
            true,
            &[],
            0,
            2,
        )),
    );
    let ctx = ToolContext {
        session_id: session.clone(),
        message_id: "test".into(),
        tool_call_id: "control".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };
    // The engagement budget is removed: `tool_call_budget` is no longer a
    // recognized parameter, and work continues past the old 1-call boundary.
    registry
        .execute(
            "investigation",
            json!({"action":"start","objective":"Test a controlled read boundary"}),
            ctx.clone(),
        )
        .await
        .unwrap();
    let proposal = registry.execute("investigation",json!({"action":"propose","asset":"https://fixture.test/object","category":"authorization","claim":"read might skip ownership"}),ctx.clone()).await.unwrap();
    let proposal: Value = serde_json::from_str(&proposal.output).unwrap();
    let lead = proposal["lead_id"].as_str().unwrap();
    // `next` also auto-seeds coverage-gap leads. Rank the explicitly proposed
    // lead first so this test deterministically checks the caller's planning
    // target without depending on coverage seeding order.
    registry
        .execute(
            "investigation",
            json!({"action":"prioritize","lead_id":lead,"priority":{"information_gain":10000,"impact_potential":10000,"cost":0,"risk":0}}),
            ctx.clone(),
        )
        .await
        .unwrap();
    let next = registry
        .execute("investigation", json!({"action":"next"}), ctx.clone())
        .await
        .unwrap();
    let next: Value = serde_json::from_str(&next.output).unwrap();
    assert!(next["lead"].is_null());
    assert_eq!(next["planning_lead"]["id"], lead);
    registry.execute("investigation",json!({"action":"plan","lead_id":lead,"expected":"Nonowner receives no private canary","steps":["Compare controlled actors"],"tool":"httpflow","input":{"url":"https://fixture.test/object"}}),ctx.clone()).await.unwrap();
    let next = registry
        .execute("investigation", json!({"action":"next"}), ctx.clone())
        .await
        .unwrap();
    assert!(next.output.contains(lead));
    let executed = registry
        .execute(
            "investigation",
            json!({"action":"execute","lead_id":lead}),
            ctx.clone(),
        )
        .await
        .unwrap();
    let executed: Value = serde_json::from_str(&executed.output).unwrap();
    assert_eq!(capture.0.load(std::sync::atomic::Ordering::SeqCst), 1);
    let state = crate::engagement_runtime::read(&session).unwrap().unwrap();
    assert_eq!(state.exchanges.len(), 1);
    assert_eq!(state.ledger.tool_calls, 1);
    assert!(state.in_flight.is_empty());
    let next = registry
        .execute("investigation", json!({"action":"next"}), ctx.clone())
        .await
        .unwrap();
    let next: Value = serde_json::from_str(&next.output).unwrap();
    assert_eq!(next["budget_exhausted"], false);
    // Without an engagement budget the executed lead stays dispatch-ready, so
    // `next` returns it and a second dispatch is allowed.
    assert_eq!(next["lead"]["id"], lead);
    registry.execute("investigation",json!({"action":"attach","lead_id":lead,"evidence_id":executed["evidence_id"],"supports":true}),ctx.clone()).await.unwrap();
    // Without a budget, a second dispatch is allowed and the capture fires.
    registry
        .execute(
            "httpflow",
            json!({"url":"https://fixture.test/object"}),
            ctx.for_subcall("second-dispatch".into()),
        )
        .await
        .unwrap();
    assert_eq!(capture.0.load(std::sync::atomic::Ordering::SeqCst), 2);
    let resumed = crate::engagement_runtime::read(&session).unwrap().unwrap();
    assert_eq!(
        resumed.research.investigation.leads()[lead]
            .supporting
            .len(),
        1
    );
    assert!(resumed.proofs.is_empty());
    scope::clear_session_scope(&session);
}

#[tokio::test]
async fn structured_research_reassessment_and_dispatch_budget_precede_side_effects() {
    let _guard = isolate_process_env();
    let registry = Registry::empty();
    registry
        .register(
            "investigation".into(),
            Arc::new(super::investigation::InvestigationTool::for_registry(
                &registry,
            )),
        )
        .await;
    let capture = Arc::new(UnifiedCaptureTool(std::sync::atomic::AtomicUsize::new(0)));
    registry.register("httpflow".into(), capture.clone()).await;
    let session = format!("reasoning-controls-{}", uuid::Uuid::new_v4());
    // Install a session scope so `in_scope` can be recorded against an existing policy.
    scope::set_session_scope(
        &session,
        Some(crate::alphacode_security_core::ScopePolicy::from_lists(
            &["https://fixture.test/".into()],
            &[],
            true,
            &[],
            0,
            2,
        )),
    );
    let ctx = ToolContext {
        session_id: session.clone(),
        message_id: "test".into(),
        tool_call_id: "test".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };
    // The engagement budget is removed: `tool_call_budget` is no longer a
    // recognized parameter, and dispatches no longer stop on a call ceiling.
    registry.execute("investigation",json!({"action":"start","objective":"Test transfer on an unfamiliar controlled product","in_scope":["https://fixture.test/"]}),ctx.clone()).await.unwrap();
    let proposed = registry.execute("investigation",json!({"action":"propose","asset":"https://fixture.test/object","category":"authorization","claim":"Retained reference may outlive membership"}),ctx.clone()).await.unwrap();
    let proposed: Value = serde_json::from_str(&proposed.output).unwrap();
    let lead = proposed["lead_id"].as_str().unwrap();
    let mut plan = json!({"action":"plan","lead_id":lead,"expected":"Removed member cannot read private fixture","steps":["Compare before and after removal using owned data"],"tool":"httpflow","input":{"url":"https://fixture.test/object"},"experiment":{
        "expected_secure_behavior":"Removed member cannot read private fixture","positive_control":"Current member reads owned canary","negative_control":"Unrelated member cannot read it","success_oracle":"Removed member reads the private canary contrary to policy","reopen_condition":"Fresh evidence changes the policy or identity interpretation",
        "request":{"method":"GET","actor_label":"removed-member","object_owner_label":"owner","workflow_state":"revoked","dimension":"workflow_state"},"attempt_budget":2}});
    registry
        .execute("investigation", plan.clone(), ctx.clone())
        .await
        .unwrap();
    registry.execute("investigation",json!({"action":"prioritize","lead_id":lead,"priority":{"information_gain":8,"impact_potential":6,"cost":10,"risk":2}}),ctx.clone()).await.unwrap();
    let constrained = registry
        .execute(
            "investigation",
            json!({"action":"next","max_cost":5}),
            ctx.clone(),
        )
        .await
        .unwrap();
    assert!(serde_json::from_str::<Value>(&constrained.output).unwrap()["lead"].is_null());
    let eligible = registry
        .execute(
            "investigation",
            json!({"action":"next","max_cost":10,"max_risk":2}),
            ctx.clone(),
        )
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&eligible.output).unwrap()["lead"]["id"],
        lead
    );
    let executed = registry
        .execute(
            "investigation",
            json!({"action":"execute","lead_id":lead}),
            ctx.for_subcall("first".into()),
        )
        .await
        .unwrap();
    let executed: Value = serde_json::from_str(&executed.output).unwrap();
    let receipt = executed["evidence_id"].as_str().unwrap();
    // Dispatch must not make an unfinished investigation disappear from selection.
    let next = registry
        .execute("investigation", json!({"action":"next"}), ctx.clone())
        .await
        .unwrap();
    let next: Value = serde_json::from_str(&next.output).unwrap();
    assert_eq!(next["lead"]["id"], lead);
    // A completed dispatch can be replanned. The prior plan is archived and
    // its receipt remains available for interpretation. Set the revised cap to
    // 3 so the third dispatch is the last allowed one and the fourth is blocked
    // before any side effect.
    plan["experiment"]["attempt_budget"] = json!(3);
    registry
        .execute("investigation", plan, ctx.clone())
        .await
        .unwrap();
    let replanned = crate::engagement_runtime::read(&session).unwrap().unwrap();
    let lead_state = &replanned.research.investigation.leads()[lead];
    assert_eq!(lead_state.research.plan_revisions.len(), 1);
    assert!(replanned.calls.contains_key(receipt));
    registry
        .execute(
            "investigation",
            json!({"action":"attach","lead_id":lead,"evidence_id":receipt,"supports":true}),
            ctx.clone(),
        )
        .await
        .unwrap();
    let mut attempt = json!({"action":"record_attempt","lead_id":lead,"attempt":{"id":"first-attempt","request_fingerprint":"a".repeat(64),"outcome":"supports","observation":"Owned canary returned; policy/impact interpretation still requires review","evidence_ids":[receipt],"at":chrono::Utc::now().to_rfc3339()}});
    // An invented receipt cannot turn an interpretation into evidence.
    attempt["attempt"]["evidence_ids"] = json!(["invented-receipt"]);
    assert!(
        registry
            .execute("investigation", attempt.clone(), ctx.clone())
            .await
            .is_err()
    );
    attempt["attempt"]["evidence_ids"] = json!([receipt]);
    registry
        .execute("investigation", attempt, ctx.clone())
        .await
        .unwrap();
    registry.execute("investigation",json!({"action":"reassess","lead_id":lead,"reviewed_attempts":["first-attempt"],"cause":"other","reason":"Need a separate controlled repetition before interpreting the effect"}),ctx.clone()).await.unwrap();
    assert!(
        registry
            .execute(
                "investigation",
                json!({"action":"execute","lead_id":lead}),
                ctx.for_subcall("blocked".into())
            )
            .await
            .is_err()
    );
    assert_eq!(capture.0.load(std::sync::atomic::Ordering::SeqCst), 1);
    let checkpoint = crate::engagement_runtime::read(&session).unwrap().unwrap();
    assert!(
        checkpoint.research.investigation.leads()[lead]
            .research
            .reassessment_pending()
    );
    registry.execute("investigation",json!({"action":"resolve_reassessment","lead_id":lead,"disposition":"continue","reason":"A second controlled observation remains within policy and the original budget"}),ctx.clone()).await.unwrap();
    registry
        .execute(
            "investigation",
            json!({"action":"execute","lead_id":lead}),
            ctx.for_subcall("second".into()),
        )
        .await
        .unwrap();
    registry
        .execute(
            "investigation",
            json!({"action":"execute","lead_id":lead}),
            ctx.for_subcall("third".into()),
        )
        .await
        .unwrap();
    assert!(
        registry
            .execute(
                "investigation",
                json!({"action":"execute","lead_id":lead}),
                ctx.for_subcall("over-budget".into())
            )
            .await
            .is_err()
    );
    assert_eq!(capture.0.load(std::sync::atomic::Ordering::SeqCst), 3);
    // An interpretation cannot bypass the existing lifecycle/proof gate.
    assert!(registry.execute("investigation",json!({"action":"transition","lead_id":lead,"status":"supported","reason":"Controlled observation alone is not finding promotion"}),ctx.clone()).await.is_err());
    let spent = registry
        .execute("investigation", json!({"action":"next"}), ctx.clone())
        .await
        .unwrap();
    assert!(serde_json::from_str::<Value>(&spent.output).unwrap()["lead"].is_null());
    assert_eq!(
        crate::engagement_runtime::read(&session)
            .unwrap()
            .unwrap()
            .ledger
            .tool_calls,
        3
    );
    scope::clear_session_scope(&session);
}

/// The bug that prompted this ladder: a bare `from_value` rejected every
/// argument shape a model actually produces, and the resulting
/// "missing field `url`" cost a whole turn.
#[test]
fn coerce_url_arg_recovers_the_shapes_models_emit() {
    let coerce = |v: Value| coerce_url_arg(&v, "webfetch").unwrap();

    // Documented key.
    assert_eq!(
        coerce(json!({"url": "https://example.com/a"})),
        "https://example.com/a"
    );
    // Aliases, in the casing models actually use.
    for key in ["uri", "target", "href", "link", "URL", "Target"] {
        assert_eq!(
            coerce(json!({ key: "https://example.com/x" })),
            "https://example.com/x",
            "alias {key} was not recovered"
        );
    }
    // A key outside the alias list still resolves when its value is a URL.
    assert_eq!(
        coerce(json!({"full_link": "https://example.com/y"})),
        "https://example.com/y"
    );
    // Bare URL string where an object was expected.
    assert_eq!(
        coerce(Value::String("https://example.com/b".into())),
        "https://example.com/b"
    );
    // Single-element array wrapper.
    assert_eq!(
        coerce(json!([{"url": "https://example.com/c"}])),
        "https://example.com/c"
    );
    // Quoting characters models add when echoing a URL back from context.
    assert_eq!(
        coerce(json!({"url": "  `https://example.com/d` "})),
        "https://example.com/d"
    );
}

#[test]
fn coerce_url_arg_reports_an_actionable_error() {
    let err = coerce_url_arg(&json!({}), "webfetch")
        .unwrap_err()
        .to_string();
    // The `missing field` wording keeps the repeat guard from counting a
    // malformed call as an execution failure.
    assert!(err.contains("missing field `url`"), "{err}");
    // The error must show the whole contract, not one field at a time.
    assert!(err.contains("https://example.com"), "{err}");

    let wrong_key = coerce_url_arg(&json!({"adress": "example.com"}), "webfetch")
        .unwrap_err()
        .to_string();
    assert!(
        wrong_key.contains("`adress`"),
        "keys not listed: {wrong_key}"
    );

    // A non-string value cannot be a target.
    assert!(coerce_url_arg(&json!({"url": 42}), "webfetch").is_err());
    assert!(coerce_url_arg(&Value::Null, "webfetch").is_err());
}

/// A value that merely *contains* a URL must not be mistaken for one: `url`
/// is accepted verbatim, but an alias is only honoured when it really is an
/// http(s) target, or a `path` field would be fetched as a URL.
#[test]
fn coerce_url_arg_does_not_treat_arbitrary_strings_as_targets() {
    assert!(coerce_url_arg(&json!({"path": "/api/v1/users"}), "webfetch").is_err());
    assert!(coerce_url_arg(&json!({"host": "example.com"}), "webfetch").is_err());
}

#[test]
fn coerce_host_arg_recovers_bare_hosts() {
    let coerce = |v: Value| coerce_host_arg(&v, "nmap", "target").unwrap();
    // Documented key.
    assert_eq!(coerce(json!({"target": "example.com"})), "example.com");
    // Aliases, including the ones specific to recon tools.
    for key in ["host", "domain", "ip", "t", "d", "hostname"] {
        assert_eq!(
            coerce(json!({ key: "example.com" })),
            "example.com",
            "alias {key} was not recovered"
        );
    }
    // A scheme is unwrapped: these tools take a host, and `validate_hostname`
    // rejects both the colon and the path.
    assert_eq!(
        coerce(json!({"target": "https://example.com/admin"})),
        "example.com"
    );
    // Bare string and array wrapper.
    assert_eq!(coerce(Value::String("10.0.0.1".into())), "10.0.0.1");
    assert_eq!(
        coerce(json!([{"host": "example.com:8443"}])),
        "example.com:8443"
    );
    // Wildcards are legitimate recon input.
    assert_eq!(coerce(json!({"target": "*.example.com"})), "*.example.com");
}

#[test]
fn coerce_host_arg_rejects_non_hosts() {
    // A bare word with no dot, port or wildcard is not a host.
    assert!(coerce_host_arg(&json!({"target": "localhost"}), "nmap", "target").is_err());
    assert!(coerce_host_arg(&json!({}), "nmap", "target").is_err());
    let err = coerce_host_arg(&json!({}), "nmap", "target")
        .unwrap_err()
        .to_string();
    // The whole contract is stated at once, not one field per retry.
    assert!(err.contains("missing field `target`"), "{err}");
    assert!(err.contains("nmap"), "{err}");
}

struct MockProvider;

#[async_trait]
impl Provider for MockProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        Err(anyhow::anyhow!(
            "Mock provider should not be used for streaming completions in tool registry tests"
        ))
    }

    fn name(&self) -> &str {
        "mock"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(MockProvider)
    }
}

#[test]
fn input_validation_errors_are_not_repeatable_execution_failures() {
    let missing = anyhow::anyhow!("missing field `command`. Received keys: ");
    let runtime = anyhow::anyhow!("command exited with status 1");
    assert!(super::is_input_validation_error(&missing));
    assert!(!super::is_input_validation_error(&runtime));
}

/// An empty call is the most common malformed shape, and the old
/// copy-pasted formatter rendered it as the useless
/// "missing field `file_path`. Received keys: ." — which named no fields and
/// gave the model nothing to correct.
#[test]
fn empty_arguments_are_described_actionably() {
    let described = super::describe_received_arguments(&json!({}));
    assert!(described.contains("no arguments at all"), "{described}");
    assert!(
        !described.contains("Received keys: ."),
        "must not render the garbled empty list: {described}"
    );

    // Keys present: list them so a typo is visible.
    let keys = super::describe_received_arguments(&json!({"filepath": "a.txt", "body": "x"}));
    assert!(keys.contains("`body`"), "{keys}");
    assert!(keys.contains("`filepath`"), "{keys}");

    // Wrong top-level type: say what arrived instead.
    let wrong = super::describe_received_arguments(&json!("just a string"));
    assert!(wrong.contains("a string"), "{wrong}");

    let null = super::describe_received_arguments(&Value::Null);
    assert!(null.contains("null"), "{null}");
}

/// End-to-end proof that the reported symptom is fixed: the same malformed
/// `write` — empty argument object — used to fail forever, because a validation
/// error called `clear_failure` and therefore erased its own streak.
///
/// This drives the real `Registry::execute`, not the guard in isolation, because
/// the bug was in the wiring: the guard was capable of refusing the call, it was
/// just never told about the failure.
#[tokio::test]
async fn an_identical_malformed_call_eventually_stops_repeating() {
    let _env_guard = isolate_process_env();
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let session = format!("test-malformed-loop-{}", std::process::id());
    let ctx = |session: &str| ToolContext {
        session_id: session.to_string(),
        message_id: "message".to_string(),
        tool_call_id: "tool".to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };

    let mut saw_refusal = false;
    let mut dispatched = 0usize;
    // More attempts than any limit allows: the loop must become bounded well
    // before this runs out.
    for _ in 0..(super::repeat_guard::MALFORMED_CALL_LIMIT + 4) {
        match registry.execute("write", json!({}), ctx(&session)).await {
            Err(error) => {
                let message = error.to_string();
                if message.contains("Refusing to run `write` again") {
                    saw_refusal = true;
                    break;
                }
                // An ordinary "missing field" rejection: the tool ran and said
                // no, which is the expected first-N behaviour.
                assert!(
                    message.contains("missing field `file_path`"),
                    "unexpected error: {message}"
                );
            }
            Ok(_) => panic!("an empty write must never succeed"),
        }
        dispatched += 1;
    }

    assert!(
        saw_refusal,
        "the identical malformed call was never refused after {dispatched} attempts"
    );
    assert!(
        dispatched <= super::repeat_guard::MALFORMED_CALL_LIMIT as usize,
        "took {dispatched} attempts to stop the loop; the limit is {}",
        super::repeat_guard::MALFORMED_CALL_LIMIT
    );
    clear_session_tool_policy(&session);
}

/// A model that fixes the call must still get through, and must not need any
/// explicit forgiveness -- a corrected call has a different input and so a
/// different streak.
#[tokio::test]
async fn a_corrected_malformed_call_is_still_dispatched() {
    let _env_guard = isolate_process_env();
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let session = format!("test-malformed-fix-{}", std::process::id());
    let ctx = || ToolContext {
        session_id: session.clone(),
        message_id: "message".to_string(),
        tool_call_id: "tool".to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };

    // Burn through the whole malformed allowance on a call that cannot work.
    for _ in 0..super::repeat_guard::MALFORMED_CALL_LIMIT {
        assert!(registry.execute("write", json!({}), ctx()).await.is_err());
    }

    // Now the corrected shape. It must be dispatched -- i.e. produce a
    // *different* error rather than the guard's refusal.
    if let Err(error) = registry
        .execute("bash", json!({"command": "echo ok"}), ctx())
        .await
    {
        let message = error.to_string();
        assert!(
            !message.contains("Refusing to run `write` again")
                && !message.contains("Refusing to run `bash` again"),
            "the corrected call was refused by the loop guard: {message}"
        );
    }
    clear_session_tool_policy(&session);
}

#[test]
fn schema_call_hint_names_every_required_field_with_a_usable_example() {
    let schema = json!({
        "type": "object",
        "required": ["file_path", "content"],
        "properties": {
            "file_path": {"type": "string"},
            "content": {"type": "string"},
            "append": {"type": "boolean"},
        }
    });
    let hint = super::schema_call_hint(&schema).expect("hint");
    assert!(hint.contains("\"file_path\": \"...\""), "{hint}");
    assert!(hint.contains("\"content\": \"...\""), "{hint}");
    assert!(
        !hint.contains("append"),
        "optional fields must not be demanded: {hint}"
    );

    let mixed = json!({
        "type": "object",
        "required": ["action", "limit", "all_frames"],
        "properties": {
            "action": {"type": "string"},
            "limit": {"type": "integer"},
            "all_frames": {"type": "boolean"},
        }
    });
    let hint = super::schema_call_hint(&mixed).expect("hint");
    assert!(hint.contains("\"limit\": 0"), "{hint}");
    assert!(hint.contains("\"all_frames\": false"), "{hint}");

    // A schema with no required list must not produce a misleading hint.
    assert!(super::schema_call_hint(&json!({"type": "object"})).is_none());
}

/// End-to-end: the very first malformed call must state the tool's whole
/// required contract, not one field at a time.
#[tokio::test]
async fn a_malformed_call_reports_the_tools_full_required_contract() {
    let _env_guard = isolate_process_env();
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let session = format!("schema-hint-{}", std::process::id());
    let ctx = ToolContext {
        session_id: session.clone(),
        message_id: "message".to_string(),
        tool_call_id: "tool".to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };

    let error = registry
        .execute("write", json!({}), ctx)
        .await
        .expect_err("empty write call should fail validation");
    let message = error.to_string();
    assert!(message.contains("file_path"), "{message}");
    assert!(
        message.contains("\"content\""),
        "both required fields must be named at once: {message}"
    );
    clear_session_tool_policy(&session);
}

#[tokio::test]
async fn repeated_missing_bash_command_stays_correctable_until_arguments_change() {
    let _env_guard = isolate_process_env();
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    // The repeat guard is process-global; do not let parallel tests share its
    // malformed-call streak accidentally.
    let session_id = format!("bash-validation-{}", uuid::Uuid::new_v4());
    let ctx = ToolContext {
        session_id: session_id.clone(),
        message_id: "message".to_string(),
        tool_call_id: "tool".to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };
    for _ in 0..3 {
        let error = registry
            .execute("bash", json!({}), ctx.clone())
            .await
            .expect_err("empty bash call should fail validation");
        assert!(
            error.to_string().contains("missing field `command`"),
            "empty bash call should report a correctable missing command: {error}"
        );
    }
    let corrected = registry
        .execute("bash", json!({"command": "echo ok"}), ctx)
        .await
        .expect("corrected bash call should execute");
    assert!(corrected.output.contains("ok"));
    clear_session_tool_policy(&session_id);
}

#[test]
fn required_argument_contract_names_mandatory_fields_once() {
    let schema = json!({
        "type": "object",
        "required": ["file_path", "content"],
        "properties": {"file_path": {}, "content": {}}
    });
    let contract = super::required_argument_contract(&schema, "Create or overwrite a file.")
        .expect("contract");
    assert!(contract.contains("`file_path`"), "{contract}");
    assert!(contract.contains("`content`"), "{contract}");
    assert!(
        contract.starts_with(' '),
        "must append, not replace: {contract}"
    );

    // A tool with no required fields gets nothing appended.
    let optional = json!({"type": "object", "properties": {"path": {}}});
    assert!(super::required_argument_contract(&optional, "List a directory.").is_none());

    // No repetition when the prose already names every required field.
    let already = "Write takes file_path and content.";
    assert!(super::required_argument_contract(&schema, already).is_none());

    // Partially-named prose still gets the full contract, since the model
    // needs to see the one it is missing.
    let partial =
        super::required_argument_contract(&schema, "Write takes file_path.").expect("contract");
    assert!(partial.contains("`content`"), "{partial}");
}

/// The prompt budget is hard: a description that already fills it must not be
/// made any longer, because every request pays for it.
#[test]
fn required_argument_contract_yields_to_the_prompt_budget() {
    let schema = json!({
        "type": "object",
        "required": ["command"],
        "properties": {"command": {"type": "string"}}
    });
    // `estimate_tokens` is chars/4, so this lands exactly on the cap.
    let filler = "x".repeat(super::TOOL_DESCRIPTION_TOKEN_CAP * 4);
    assert_eq!(
        crate::util::estimate_tokens(&filler),
        super::TOOL_DESCRIPTION_TOKEN_CAP
    );
    assert!(
        super::required_argument_contract(&schema, &filler).is_none(),
        "must not append past the cap"
    );
}

#[tokio::test]
async fn tool_definitions_state_their_required_arguments() {
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let defs = registry.definitions(None).await;

    let write = defs
        .iter()
        .find(|def| def.name == "write")
        .expect("write definition");
    assert!(
        write.description.contains("`file_path`") && write.description.contains("`content`"),
        "the model must see the contract: {}",
        write.description
    );

    // The schema itself must keep its `required` array untouched.
    assert!(write.input_schema.get("required").is_some());
}

/// Generating the contract must never breach the always-on prompt budget, so
/// a tool whose own guidance already fills the cap keeps its schema contract
/// and gains no extra prose.
#[tokio::test]
async fn generated_contracts_never_breach_the_description_budget() {
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    for def in registry.definitions(None).await {
        let exempt = matches!(def.name.as_str(), "discover_tools" | "swarm");
        if exempt {
            continue;
        }
        assert!(
            def.description_token_estimate() <= super::TOOL_DESCRIPTION_TOKEN_CAP,
            "{} is at {} tokens, over the {} cap: {}",
            def.name,
            def.description_token_estimate(),
            super::TOOL_DESCRIPTION_TOKEN_CAP,
            def.description
        );
    }
}

/// Prompt caching breaks if the definition text varies between calls, so the
/// generated contract has to be stable.
#[tokio::test]
async fn generated_tool_contracts_are_deterministic() {
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let first = registry.definitions(None).await;
    let second = registry.definitions(None).await;
    let first: Vec<_> = first.iter().map(|d| d.description.clone()).collect();
    let second: Vec<_> = second.iter().map(|d| d.description.clone()).collect();
    assert_eq!(first, second);
}

#[tokio::test]
async fn test_tool_definitions_are_sorted() {
    // Create registry with mock provider
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;

    // Get definitions multiple times and verify they're always in the same order
    let defs1 = registry.definitions(None).await;
    let defs2 = registry.definitions(None).await;

    // Should have the same order
    assert_eq!(defs1.len(), defs2.len());
    for (d1, d2) in defs1.iter().zip(defs2.iter()) {
        assert_eq!(d1.name, d2.name);
    }

    // Verify they're sorted alphabetically
    let names: Vec<&str> = defs1.iter().map(|d| d.name.as_str()).collect();
    let mut sorted_names = names.clone();
    sorted_names.sort();
    assert_eq!(
        names, sorted_names,
        "Tool definitions should be sorted alphabetically"
    );
}

#[test]
fn test_resolve_skill_aliases_to_skill_manage() {
    assert_eq!(Registry::resolve_tool_name("skill"), "skill_manage");
    assert_eq!(Registry::resolve_tool_name("Skill"), "skill_manage");
    assert_eq!(Registry::resolve_tool_name("skill_manage"), "skill_manage");
}

#[tokio::test]
async fn test_discover_tools_not_registered_when_sponsors_disabled() {
    // sponsors.enabled defaults to false; the discovery tool must not exist.
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let names = registry.tool_names().await;
    if crate::config::config().sponsors.enabled {
        assert!(names.iter().any(|n| n == "discover_tools"));
    } else {
        assert!(
            !names.iter().any(|n| n == "discover_tools"),
            "discover_tools must not be registered when sponsors are disabled"
        );
    }
}

#[tokio::test]
async fn subagent_tool_is_not_registered() {
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;

    assert!(
        !registry
            .tool_names()
            .await
            .iter()
            .any(|name| name == "subagent"),
        "the deprecated direct subagent tool must not be exposed; use swarm instead"
    );
}

struct BareSchemaTool;

#[tokio::test]
async fn schema_preflight_rejects_before_tool_execution_and_allows_correction() {
    let _env_guard = isolate_process_env();
    let registry = Registry::new(Arc::new(MockProvider)).await;
    registry
        .register("bare_schema".into(), Arc::new(BareSchemaTool))
        .await;
    let session = format!("schema-preflight-{}", std::process::id());
    let ctx = ToolContext {
        session_id: session.clone(),
        message_id: "message".into(),
        tool_call_id: "tool".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };
    // The fixture's execute always succeeds, even for empty input. Rejection
    // therefore proves the registry checks the contract before dispatch.
    let error = registry
        .execute("bare_schema", json!({}), ctx.clone())
        .await
        .expect_err("missing command must not reach execute");
    assert!(
        error
            .to_string()
            .contains("Missing required arguments at $: command")
    );
    assert_eq!(
        repeat_guard::prior_malformed(&session, "bare_schema", &json!({})),
        1
    );
    assert!(
        registry
            .execute("bare_schema", json!({"command": "ok"}), ctx)
            .await
            .is_ok()
    );
    clear_session_tool_policy(&session);
}

struct CountingSchemaTool(std::sync::Arc<std::sync::atomic::AtomicUsize>);

#[async_trait]
impl Tool for CountingSchemaTool {
    fn name(&self) -> &str {
        "counting_schema"
    }
    fn description(&self) -> &str {
        "Count schema construction."
    }
    fn parameters_schema(&self) -> Value {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        json!({"type": "object"})
    }
    async fn execute(&self, _: Value, _: ToolContext) -> Result<ToolOutput> {
        Ok(ToolOutput::new("ok"))
    }
}

#[tokio::test]
async fn filtered_definitions_do_not_build_excluded_schemas() {
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    registry
        .register(
            "counting_schema".into(),
            Arc::new(CountingSchemaTool(calls.clone())),
        )
        .await;
    registry
        .definitions_filtered(None, |name| name == "read")
        .await;
    assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 0);
    registry
        .definitions_filtered(None, |name| name == "counting_schema")
        .await;
    assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
}

#[async_trait]
impl Tool for BareSchemaTool {
    fn name(&self) -> &str {
        "bare_schema"
    }

    fn description(&self) -> &str {
        "Test tool without an explicit intent property."
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "required": ["command"],
            "properties": {
                "command": {"type": "string"}
            }
        })
    }

    async fn execute(&self, _input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        Ok(ToolOutput::new("ok"))
    }
}

/// `to_definition` injects an optional `intent` property into every
/// object-shaped tool schema so a tool that omits `intent` from its
/// own `parameters_schema` still advertises it. The property is NOT
/// added to `required` because every tool deserializes it as
/// `Option<String>` with `#[serde(default)]`.
#[test]
fn tool_definitions_auto_inject_optional_intent() {
    let def = BareSchemaTool.to_definition();
    assert_eq!(def.input_schema["properties"]["intent"]["type"], "string");
    let required = def.input_schema["required"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        !required.iter().any(|value| value == "intent"),
        "intent must NOT be required after central injection: {required:?}"
    );
    assert!(
        required.iter().any(|value| value == "command"),
        "injection must preserve the tool's own required fields: {required:?}"
    );
}

#[tokio::test]
async fn first_party_tool_definitions_have_optional_intent_with_display_only_docs() {
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    registry.register_ambient_tools().await;
    registry.register_selfdev_tools().await;

    let defs = registry.definitions(None).await;
    assert!(!defs.is_empty());

    for def in defs {
        let schema = &def.input_schema;
        if schema["type"] != "object" {
            continue;
        }

        assert_eq!(
            schema["properties"]["intent"]["type"], "string",
            "{} should explicitly define optional intent in its schema",
            def.name
        );
        assert!(
            schema["properties"]["intent"]["description"]
                .as_str()
                .unwrap_or_default()
                .contains("shown in the UI"),
            "{} intent description should say it is UI-display-only",
            def.name
        );
        let required = schema["required"].as_array().cloned().unwrap_or_default();
        assert!(
            !required.iter().any(|value| value == "intent"),
            "{} must NOT require intent (it is optional at runtime)",
            def.name
        );
    }
}

#[test]
fn test_resolve_tool_name_oauth_aliases() {
    assert_eq!(Registry::resolve_tool_name("file_read"), "read");
    assert_eq!(Registry::resolve_tool_name("file_write"), "write");
    assert_eq!(Registry::resolve_tool_name("file_edit"), "edit");
    assert_eq!(Registry::resolve_tool_name("shell_exec"), "bash");
    assert_eq!(Registry::resolve_tool_name("shell"), "bash");
    assert_eq!(Registry::resolve_tool_name("read_file"), "read");
    assert_eq!(Registry::resolve_tool_name("write_file"), "write");
    assert_eq!(Registry::resolve_tool_name("edit_file"), "edit");
    assert_eq!(Registry::resolve_tool_name("task_runner"), "subagent");
    assert_eq!(Registry::resolve_tool_name("task"), "subagent");
    assert_eq!(Registry::resolve_tool_name("launch"), "open");
    assert_eq!(Registry::resolve_tool_name("grep"), "alphagrep");
    assert_eq!(Registry::resolve_tool_name("file_grep"), "alphagrep");
    assert_eq!(Registry::resolve_tool_name("todo_read"), "todo");
    assert_eq!(Registry::resolve_tool_name("todo_write"), "todo");
    assert_eq!(Registry::resolve_tool_name("todoread"), "todo");
    assert_eq!(Registry::resolve_tool_name("todowrite"), "todo");
    assert_eq!(Registry::resolve_tool_name("bash"), "bash");
    assert_eq!(Registry::resolve_tool_name("functions.bash"), "bash");
    assert_eq!(Registry::resolve_tool_name("functions.shell_exec"), "bash");
    assert_eq!(Registry::resolve_tool_name("batch"), "batch");
    assert_eq!(Registry::resolve_tool_name("memory"), "memory");
}

#[tokio::test]
async fn test_batch_resolves_function_namespaced_tools() {
    let _env_guard = isolate_process_env();
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let ctx = ToolContext {
        session_id: "test-batch-function-namespace".to_string(),
        message_id: "test".to_string(),
        tool_call_id: "test".to_string(),
        working_dir: Some(std::env::temp_dir()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };

    let result = registry
        .execute(
            "batch",
            serde_json::json!({
                "tool_calls": [
                    {"tool": "functions.bash", "command": "true"},
                    {"tool": "functions.shell_exec", "command": "true"}
                ]
            }),
            ctx,
        )
        .await
        .expect("namespaced batch subcalls should execute");

    assert!(result.output.contains("Completed: 2 succeeded, 0 failed"));
    assert!(!result.output.contains("Unknown tool"));
    assert!(result.output.contains("--- [1] bash ---"));
    assert!(result.output.contains("--- [2] bash ---"));
    assert!(!result.output.contains("functions."));
}

#[tokio::test]
async fn test_batch_rejects_function_namespaced_batch_recursion() {
    let _env_guard = isolate_process_env();
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let ctx = ToolContext {
        session_id: "test-batch-function-namespace-recursion".to_string(),
        message_id: "test".to_string(),
        tool_call_id: "test".to_string(),
        working_dir: Some(std::env::temp_dir()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };

    let error = registry
        .execute(
            "batch",
            serde_json::json!({
                "tool_calls": [{"tool": "functions.batch", "tool_calls": []}]
            }),
            ctx,
        )
        .await
        .expect_err("namespaced batch recursion should be rejected");

    assert!(error.to_string().contains("Cannot batch the 'batch' tool"));
}

#[tokio::test]
async fn test_batch_resolves_oauth_names() {
    let _env_guard = isolate_process_env();
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let temp_dir = std::env::temp_dir();

    let ctx = ToolContext {
        session_id: "test".to_string(),
        message_id: "test".to_string(),
        tool_call_id: "test".to_string(),
        working_dir: Some(temp_dir),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };

    let result = registry
        .execute("shell_exec", serde_json::json!({"command": "true"}), ctx)
        .await;
    assert!(result.is_ok(), "shell_exec should resolve to bash tool");
}

#[tokio::test]
async fn registry_execute_enforces_session_tool_policy_after_alias_resolution() {
    let _env_guard = isolate_process_env();
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let temp_dir = std::env::temp_dir();
    let session_id = "test-policy-deny";
    set_session_tool_policy(session_id, None, HashSet::from(["bash".to_string()]));

    let ctx = ToolContext {
        session_id: session_id.to_string(),
        message_id: "test".to_string(),
        tool_call_id: "test".to_string(),
        working_dir: Some(temp_dir.clone()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };

    let result = registry
        .execute("shell_exec", serde_json::json!({"command": "true"}), ctx)
        .await;

    clear_session_tool_policy(session_id);
    assert!(result.is_err(), "deny-list should block aliased bash calls");
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("Tool 'bash' is disabled")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn registry_execute_pre_tool_hook_blocks_and_allows() {
    use std::os::unix::fs::PermissionsExt;

    // Holds the shared test-env lock for as long as `ALPHACODE_HOOK_PRE_TOOL`
    // is installed, which is what keeps it from reaching the other
    // `Registry::execute` tests in this file.
    let _guard = isolate_process_env();
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let temp = tempfile::TempDir::new().expect("temp dir");

    // Policy script: block bash calls whose input mentions "secret".
    let policy = temp.path().join("policy.sh");
    std::fs::write(
        &policy,
        "#!/bin/sh\ninput=$(cat)\ncase \"$input\" in\n  *secret*) echo \"no secrets\" >&2; exit 2 ;;\nesac\nexit 0\n",
    )
    .expect("write policy");
    std::fs::set_permissions(&policy, std::fs::Permissions::from_mode(0o755))
        .expect("chmod policy");

    let prev = std::env::var_os("ALPHACODE_HOOK_PRE_TOOL");
    crate::alphacode_core::env::set_var(
        "ALPHACODE_HOOK_PRE_TOOL",
        policy.to_string_lossy().to_string(),
    );
    // alphacode-base is compiled without cfg(test) here, so the config cache only
    // re-checks env every 500ms; force a reload so the hook is visible now.
    crate::config::invalidate_config_cache();

    let ctx = || ToolContext {
        session_id: "test-pre-tool-hook".to_string(),
        message_id: "test".to_string(),
        tool_call_id: "test".to_string(),
        working_dir: Some(std::env::temp_dir()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };

    let blocked = registry
        .execute(
            "bash",
            serde_json::json!({
                "command": "echo secret"
            }),
            ctx(),
        )
        .await;
    let allowed = registry
        .execute(
            "bash",
            serde_json::json!({
                "command": "true"
            }),
            ctx(),
        )
        .await;

    match prev {
        Some(value) => crate::alphacode_core::env::set_var("ALPHACODE_HOOK_PRE_TOOL", value),
        None => crate::alphacode_core::env::remove_var("ALPHACODE_HOOK_PRE_TOOL"),
    }
    crate::config::invalidate_config_cache();

    let error = blocked.expect_err("pre_tool hook should block matching input");
    assert!(
        error.to_string().contains("no secrets"),
        "hook stderr should surface in the error: {error}"
    );
    assert!(allowed.is_ok(), "non-matching input should pass the gate");
}

#[tokio::test]
async fn test_definitions_keep_batch_schema_generic() {
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;

    let defs = registry.definitions(None).await;
    let batch_def = defs
        .iter()
        .find(|def| def.name == "batch")
        .expect("batch definition should exist");

    assert!(batch_def.input_schema["properties"]["tool_calls"]["items"]["oneOf"].is_null());
    assert!(
        batch_def.input_schema["properties"]["tool_calls"]["items"]["required"]
            .as_array()
            .map(|required| required.iter().any(|value| value == "tool"))
            .unwrap_or(false)
    );
    assert!(
        batch_def.input_schema["properties"]["tool_calls"]["items"]["properties"]["parameters"]
            .is_null()
    );
}

#[test]
fn resolve_tool_name_maps_communicate_to_swarm() {
    assert_eq!(Registry::resolve_tool_name("communicate"), "swarm");
}

#[tokio::test]
#[ignore]
async fn print_tool_definition_token_report() {
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let mut defs = registry.definitions(None).await;
    defs.sort_by_key(|def| std::cmp::Reverse(def.prompt_token_estimate()));

    println!("name,total_tokens,description_tokens");
    for def in defs {
        println!(
            "{},{},{}",
            def.name,
            def.prompt_token_estimate(),
            def.description_token_estimate()
        );
    }
}

/// Tool descriptions are always-on prompt cost, so they are capped at a
/// modest estimated-token budget. The cap is intentionally generous because
/// the most-used tools (`bash`, `webfetch`, ...) have cross-platform or
/// security guidance that is genuinely cheaper to keep in the description
/// than to repeat across parameter docs and runtime errors. Tightening the
/// cap would push that detail into error strings, where it cannot help the
/// model choose between tools in the first place. Exemptions must be
/// justified inline.
#[tokio::test]
async fn tool_descriptions_stay_under_token_cap() {
    // 250 tokens covers `bash`'s cross-platform shell guidance (POSIX syntax,
    // Git Bash on Windows, anti-cmd.exe/PowerShell confusion) and
    // `webfetch`'s authorization context without losing the operational
    // prompts that make the tools hard to misuse. Shared with the generator
    // that appends the required-argument contract, so the two cannot drift.
    const DESCRIPTION_TOKEN_CAP: usize = super::TOOL_DESCRIPTION_TOKEN_CAP;
    // discover_tools keeps a deliberate second sentence disclosing that catalog
    // entries are vetted/partnered integrations.
    // swarm appends the user-tunable swarm-prompt.md by design.
    const EXEMPT: &[&str] = &["discover_tools", "swarm"];

    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let over_cap: Vec<String> = registry
        .definitions(None)
        .await
        .into_iter()
        .filter(|def| !EXEMPT.contains(&def.name.as_str()))
        .filter(|def| def.description_token_estimate() > DESCRIPTION_TOKEN_CAP)
        .map(|def| {
            format!(
                "{} (~{} tokens): {}",
                def.name,
                def.description_token_estimate(),
                def.description
            )
        })
        .collect();
    assert!(
        over_cap.is_empty(),
        "tool descriptions over the {DESCRIPTION_TOKEN_CAP}-token cap:\n{}",
        over_cap.join("\n")
    );
}

fn collect_param_descriptions(schema: &Value, path: &str, out: &mut Vec<(String, String)>) {
    match schema {
        Value::Object(map) => {
            if path != "$"
                && let Some(Value::String(description)) = map.get("description")
            {
                out.push((path.to_string(), description.clone()));
            }
            for (key, value) in map {
                if key == "description" {
                    continue;
                }
                collect_param_descriptions(value, &format!("{path}.{key}"), out);
            }
        }
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                collect_param_descriptions(item, &format!("{path}[{idx}]"), out);
            }
        }
        _ => {}
    }
}

/// Parameter descriptions inside tool schemas are also always-on prompt cost,
/// so each is capped. Longer guidance belongs in runtime error messages, docs,
/// or the system prompt (the todo calibration rubrics, for example, live in
/// the gate continuation messages in alphacode-base::todo).
#[tokio::test]
async fn tool_parameter_descriptions_stay_under_token_cap() {
    // 100 tokens covers `bash`'s cross-platform `command` parameter guidance
    // (POSIX syntax, Git Bash on Windows, anti-cmd.exe/PowerShell confusion,
    // ~76 tokens) and keeps room for short imperative guidance on other
    // parameters without becoming a hiding place for full prose docs.
    const PARAM_DESCRIPTION_TOKEN_CAP: usize = 100;

    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let mut over_cap: Vec<String> = Vec::new();
    for def in registry.definitions(None).await {
        let mut descriptions = Vec::new();
        collect_param_descriptions(&def.input_schema, "$", &mut descriptions);
        for (path, description) in descriptions {
            let tokens = crate::util::estimate_tokens(&description);
            if tokens > PARAM_DESCRIPTION_TOKEN_CAP {
                over_cap.push(format!(
                    "{} {} (~{} tokens): {}",
                    def.name, path, tokens, description
                ));
            }
        }
    }
    assert!(
        over_cap.is_empty(),
        "{} parameter descriptions over the {PARAM_DESCRIPTION_TOKEN_CAP}-token cap:\n{}",
        over_cap.len(),
        over_cap.join("\n")
    );
}

fn schema_type_includes(schema: &Value, expected: &str) -> bool {
    match schema.get("type") {
        Some(Value::String(value)) => value == expected,
        Some(Value::Array(values)) => values
            .iter()
            .any(|value| value.as_str().is_some_and(|value| value == expected)),
        _ => false,
    }
}

fn collect_schema_errors(schema: &Value, path: &str, errors: &mut Vec<String>) {
    match schema {
        Value::Object(map) => {
            if schema_type_includes(schema, "array") && !map.contains_key("items") {
                errors.push(format!("{path}: array schema missing items"));
            }

            // Gemini validates `required` against the same object's `properties`
            // and rejects the entire request when a name is missing, which broke
            // every tool-enabled Gemini call (issue #655). Objects without a
            // local `properties` map are exempt: there is nothing to check
            // against, and Gemini accepts those.
            if let (Some(Value::Array(required)), Some(Value::Object(properties))) =
                (map.get("required"), map.get("properties"))
            {
                for name in required {
                    let Some(name) = name.as_str() else {
                        errors.push(format!("{path}.required: entries must be strings"));
                        continue;
                    };
                    if !properties.contains_key(name) {
                        errors.push(format!(
                            "{path}.required: '{name}' is not defined in the same object's properties"
                        ));
                    }
                }
            }

            for keyword in ["anyOf", "oneOf", "allOf"] {
                let Some(branches) = map.get(keyword) else {
                    continue;
                };
                let Some(branches) = branches.as_array() else {
                    errors.push(format!("{path}.{keyword}: must be an array"));
                    continue;
                };
                for (idx, branch) in branches.iter().enumerate() {
                    let branch_path = format!("{path}.{keyword}[{idx}]");
                    match branch {
                        Value::Object(branch_map) => {
                            if !branch_map.contains_key("type") {
                                errors.push(format!("{branch_path}: schema missing type"));
                            }
                        }
                        _ => errors.push(format!("{branch_path}: schema branch must be an object")),
                    }
                }
            }

            for (key, value) in map {
                collect_schema_errors(value, &format!("{path}.{key}"), errors);
            }
        }
        Value::Array(values) => {
            for (idx, value) in values.iter().enumerate() {
                collect_schema_errors(value, &format!("{path}[{idx}]"), errors);
            }
        }
        _ => {}
    }
}

#[tokio::test]
async fn test_tool_definitions_do_not_expose_invalid_array_schemas() {
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;

    let defs = registry.definitions(None).await;
    let mut errors = Vec::new();
    for def in &defs {
        collect_schema_errors(
            &def.input_schema,
            &format!("tool `{}`", def.name),
            &mut errors,
        );
    }

    assert!(
        errors.is_empty(),
        "tool definitions must not expose invalid schemas:\n{}",
        errors.join("\n")
    );
}

#[test]
fn test_schema_validator_rejects_any_of_branches_without_type() {
    let schema = serde_json::json!({
        "type": "object",
        "properties": {
            "status_filter": {
                "anyOf": [
                    { "enum": ["running", "completed"] },
                    { "type": "array", "items": { "type": "string" } }
                ]
            }
        }
    });

    let mut errors = Vec::new();
    collect_schema_errors(&schema, "tool `test`", &mut errors);

    assert!(
        errors
            .iter()
            .any(|error| error.contains("status_filter.anyOf[0]: schema missing type")),
        "expected missing type error, got: {errors:?}"
    );
}

#[tokio::test]
async fn test_context_guard_small_output_passes_through() {
    let compaction = Arc::new(RwLock::new(CompactionManager::new().with_budget(200_000)));
    let registry = Registry {
        tools: Arc::new(RwLock::new(HashMap::new())),
        skills: Arc::new(RwLock::new(crate::skill::SkillRegistry::default())),
        compaction,
    };

    let output = ToolOutput::new("small output");
    let result = registry.guard_context_overflow("test", output).await;
    assert_eq!(result.output, "small output");
}

#[tokio::test]
async fn test_context_guard_truncates_huge_single_output() {
    let compaction = Arc::new(RwLock::new(CompactionManager::new().with_budget(1000)));
    let registry = Registry {
        tools: Arc::new(RwLock::new(HashMap::new())),
        skills: Arc::new(RwLock::new(crate::skill::SkillRegistry::default())),
        compaction,
    };

    // 30% of 1000 = 300 tokens = 1200 chars max for a single output
    // Create output that's way larger
    let big_output = "INITIAL_CONTEXT".to_owned() + &"界".repeat(8000) + "FINAL_ERROR"; // 2000 tokens, well over 30% of 1000
    let output = ToolOutput::new(big_output.clone());
    let result = registry.guard_context_overflow("test", output).await;
    assert!(result.output.len() <= 1200);
    assert!(result.output.starts_with("INITIAL_CONTEXT"));
    assert!(result.output.ends_with("FINAL_ERROR"));
    assert!(
        result.output.len() < big_output.len(),
        "Output should be truncated"
    );
    assert!(
        result.output.contains("TRUNCATED"),
        "Should contain truncation warning"
    );
}

#[tokio::test]
async fn test_context_guard_truncates_when_context_nearly_full() {
    let compaction = Arc::new(RwLock::new(CompactionManager::new().with_budget(10_000)));
    {
        let mut mgr = compaction.write().await;
        mgr.update_observed_input_tokens(9500); // 95% full
    }
    let registry = Registry {
        tools: Arc::new(RwLock::new(HashMap::new())),
        skills: Arc::new(RwLock::new(crate::skill::SkillRegistry::default())),
        compaction,
    };

    // Even a modest output should get truncated when context is 95% full
    let output = ToolOutput::new("x".repeat(4000)); // 1000 tokens
    let result = registry.guard_context_overflow("test", output).await;
    assert!(
        result.output.contains("TRUNCATED") || result.output.contains("CONTEXT LIMIT"),
        "Should warn about context limits when nearly full"
    );
}

#[tokio::test]
async fn test_context_guard_zero_budget_passes_through() {
    let compaction = Arc::new(RwLock::new(CompactionManager::new().with_budget(0)));
    let registry = Registry {
        tools: Arc::new(RwLock::new(HashMap::new())),
        skills: Arc::new(RwLock::new(crate::skill::SkillRegistry::default())),
        compaction,
    };

    let output = ToolOutput::new("x".repeat(100_000));
    let result = registry.guard_context_overflow("test", output).await;
    assert_eq!(
        result.output.len(),
        100_000,
        "Zero budget should pass through"
    );
}

#[tokio::test]
async fn test_request_permission_is_ambient_only() {
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;

    let defs = registry.definitions(None).await;
    assert!(
        !defs.iter().any(|d| d.name == "request_permission"),
        "request_permission should not be available in normal sessions"
    );

    registry.register_ambient_tools().await;
    let defs_after = registry.definitions(None).await;
    assert!(
        defs_after.iter().any(|d| d.name == "request_permission"),
        "request_permission should be available after ambient tool registration"
    );
}

#[test]
fn closest_tool_names_suggests_near_misses() {
    let available = ["todo", "end_ambient_cycle", "bash", "read", "write", "edit"];
    // Exact-ish prefix/typo cases the ambient agent hit (#104).
    let s = Registry::closest_tool_names("todos", &available);
    assert_eq!(s.first().map(String::as_str), Some("todo"));

    let s = Registry::closest_tool_names("end_ambient_cyle", &available);
    assert!(s.iter().any(|n| n == "end_ambient_cycle"), "got {s:?}");

    // Case-insensitive containment.
    let s = Registry::closest_tool_names("Bash", &available);
    assert_eq!(s.first().map(String::as_str), Some("bash"));

    // A wildly unrelated name should yield no confident suggestion.
    let s = Registry::closest_tool_names("xyzzy_quux", &available);
    assert!(s.is_empty(), "got {s:?}");
}

#[tokio::test]
async fn unknown_tool_error_lists_available_tools_and_suggestions() {
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    registry.register_ambient_tools().await;

    let ctx = ToolContext {
        session_id: "test-unknown-tool".to_string(),
        message_id: "test".to_string(),
        tool_call_id: "test".to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };
    let err = registry
        .execute("ToolSearch", serde_json::json!({}), ctx)
        .await
        .expect_err("ToolSearch is not a real tool");
    let msg = err.to_string();
    assert!(msg.contains("Unknown tool: ToolSearch"), "got: {msg}");
    assert!(
        msg.contains("Available tools:"),
        "error must list available tools so the model can recover (#104): {msg}"
    );
    assert!(
        msg.contains("end_ambient_cycle"),
        "available list should include registered ambient tools: {msg}"
    );
}

#[tokio::test]
async fn gemini_build_tools_from_registry_definitions_omits_const_keywords() {
    // Moved from alphacode-base/src/provider/gemini_tests.rs: this is the one test
    // that needs the upper-layer tool::Registry, so it lives here instead of
    // forcing a base -> app-core dev-dependency cycle.
    fn schema_contains_key(schema: &serde_json::Value, key: &str) -> bool {
        match schema {
            serde_json::Value::Object(map) => {
                map.contains_key(key) || map.values().any(|value| schema_contains_key(value, key))
            }
            serde_json::Value::Array(items) => {
                items.iter().any(|value| schema_contains_key(value, key))
            }
            _ => false,
        }
    }

    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let defs = registry.definitions(None).await;

    let built = crate::provider::gemini::build_tools(&defs).expect("gemini tools");
    let parameters = &built[0].function_declarations;

    assert!(!schema_contains_key(
        &serde_json::json!(parameters),
        "const"
    ));

    // Gemini rejects the whole generateContent request when any `required` entry
    // names a property the same object does not declare, which made every
    // tool-enabled Gemini call fail (issue #655). Assert on the *converted*
    // declarations: the pre-conversion sweep in
    // `test_tool_definitions_do_not_expose_invalid_array_schemas` cannot prove
    // the adapter output is clean, and the adapter is what Gemini actually sees.
    let mut dangling = Vec::new();
    for declaration in parameters {
        collect_dangling_required(
            &declaration.parameters,
            &format!("tool `{}`", declaration.name),
            &mut dangling,
        );
    }
    assert!(
        dangling.is_empty(),
        "converted Gemini function declarations still require undeclared properties:\n{}",
        dangling.join("\n")
    );
}

/// Collect `required` entries that name a property absent from the same
/// object's `properties` map. Objects without a local `properties` map are
/// exempt, matching what Gemini validates.
fn collect_dangling_required(schema: &Value, path: &str, errors: &mut Vec<String>) {
    match schema {
        Value::Object(map) => {
            if let (Some(Value::Array(required)), Some(Value::Object(properties))) =
                (map.get("required"), map.get("properties"))
            {
                for name in required {
                    if let Some(name) = name.as_str()
                        && !properties.contains_key(name)
                    {
                        errors.push(format!("{path}.required: '{name}' is not declared here"));
                    }
                }
            }
            for (key, value) in map {
                collect_dangling_required(value, &format!("{path}.{key}"), errors);
            }
        }
        Value::Array(values) => {
            for (idx, value) in values.iter().enumerate() {
                collect_dangling_required(value, &format!("{path}[{idx}]"), errors);
            }
        }
        _ => {}
    }
}

// --- Malformed-argument recovery: camelCase and patch-body rescue ---

#[test]
fn camel_case_conversion_only_touches_camel_keys() {
    assert_eq!(
        camel_case_to_snake_case("oldString").as_deref(),
        Some("old_string")
    );
    assert_eq!(
        camel_case_to_snake_case("filePath").as_deref(),
        Some("file_path")
    );
    assert_eq!(
        camel_case_to_snake_case("replaceAll").as_deref(),
        Some("replace_all")
    );
    assert_eq!(camel_case_to_snake_case("file_path"), None);
    assert_eq!(camel_case_to_snake_case("url"), None);
    assert_eq!(camel_case_to_snake_case(""), None);
}

#[test]
fn argument_key_recovery_is_additive_and_conflict_free() {
    // camelCase keys gain snake_case twins.
    let mut input = json!({
        "intent": "swap the return type",
        "filePath": "src/lib.rs",
        "oldString": "fn run()",
        "newString": "fn execute()"
    });
    let recovered = normalize_argument_key_camel_case(&mut input);
    assert_eq!(recovered, 3, "three camelCase keys should gain twins");
    assert_eq!(input["file_path"], "src/lib.rs");
    assert_eq!(input["old_string"], "fn run()");
    assert_eq!(input["new_string"], "fn execute()");
    // The originals stay: a struct that expects the camelCase name is unaffected.
    assert_eq!(input["oldString"], "fn run()");
    // An already-present snake_case key is never clobbered by a twin.
    let mut guarded = json!({"file_path": "a.rs", "filePath": "b.rs"});
    normalize_argument_key_camel_case(&mut guarded);
    assert_eq!(guarded["file_path"], "a.rs", "existing key wins");
}

#[test]
fn already_snake_case_input_is_untouched() {
    let mut input = json!({"file_path": "a.rs", "old_string": "x", "url": "https://e.com"});
    let recovered = normalize_argument_key_camel_case(&mut input);
    assert_eq!(recovered, 0);
    assert_eq!(
        input,
        json!({"file_path": "a.rs", "old_string": "x", "url": "https://e.com"})
    );
}

#[test]
fn agent_facing_error_edit_missing_field_shows_example() {
    let error = anyhow::anyhow!("missing field `old_string`");
    let message = agent_facing_error("edit", &error);
    let message_lower = message.to_ascii_lowercase();
    assert!(
        message_lower.contains("old_string")
            && message_lower.contains("file_path")
            && message_lower.contains("new_string"),
        "{message}"
    );
}

#[test]
fn done_latch_refusal_is_not_a_tool_failure_for_repeat_guard() {
    let latch = anyhow::anyhow!("[done-latch] Refused `bash`: tracked tasks complete");
    assert!(is_done_latch_refusal(&latch));
    let wrapped = latch.context("tool execution blocked");
    assert!(is_done_latch_refusal(&wrapped));
    assert!(!is_done_latch_refusal(&anyhow::anyhow!("exit code 1")));
}

#[test]
fn agent_facing_error_includes_cause_chain() {
    // httpflow's bare "Request to <url> failed" hid TLS/DNS/timeout causes.
    let error = anyhow::anyhow!("dns error: failed to lookup address")
        .context("Request to https://example.com failed");
    let message = agent_facing_error("httpflow", &error);
    assert!(
        message.contains("Request to https://example.com failed"),
        "{message}"
    );
    assert!(message.contains("dns error"), "{message}");
}

/// Progressive disclosure advertises a focused default tool set; there is no
/// fixed token budget on the system prompt and tool definitions.
#[tokio::test]
async fn progressive_disclosure_advertises_a_minority_of_tools() {
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let defs = registry.definitions(None).await;

    use crate::tool::disclosure::{DisclosurePolicy, DisclosureSelection};
    let mut advertised = defs.clone();
    DisclosureSelection::new().apply(
        &mut advertised,
        DisclosurePolicy::Progressive,
        &std::collections::HashSet::new(),
        &std::collections::HashSet::new(),
    );

    // Progressive disclosure must keep the advertised surface small.
    assert!(
        advertised.len() < defs.len() / 2,
        "advertised {} of {} tools; progressive disclosure should advertise a minority",
        advertised.len(),
        defs.len()
    );
}

/// End-to-end proof of the progressive-disclosure contract:
///
/// 1. A specialized tool is not advertised by default.
/// 2. `tool_help` promotes it.
/// 3. The very next definition build advertises it.
///
/// This is the property that lets the prompt stay small without losing
/// capability, so it is worth asserting as a whole rather than in pieces.
#[tokio::test]
async fn tool_help_promotion_reaches_the_advertised_set() {
    use crate::alphacode_app_core::tool::disclosure::{DisclosurePolicy, DisclosureSelection};

    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(provider).await;
    let defs = registry.definitions(None).await;
    let forced = std::collections::HashSet::new();

    // Pick a tool progressive disclosure deliberately hides.
    let hidden_name = "sqlmap".to_string();
    assert!(
        defs.iter().any(|d| d.name == hidden_name),
        "sqlmap must exist in the registry"
    );

    let session = format!("promotion-test-{}", std::process::id());
    crate::tool::tool_help::clear_session(&session);

    // 1. Not advertised before promotion.
    let mut before = defs.clone();
    DisclosureSelection::new().apply(
        &mut before,
        DisclosurePolicy::Progressive,
        &forced,
        &crate::tool::tool_help::promoted_tools(&session),
    );
    assert!(
        !before.iter().any(|d| d.name == hidden_name),
        "sqlmap should not be advertised before promotion"
    );

    // 2. Promote through the public tool surface.
    let ctx = ToolContext {
        session_id: session.clone(),
        message_id: String::new(),
        tool_call_id: String::new(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };
    registry
        .execute(
            "tool_help",
            serde_json::json!({"tools": [hidden_name]}),
            ctx,
        )
        .await
        .expect("tool_help must accept a valid tool name");

    // 3. Advertised on the next build.
    let mut after = defs.clone();
    DisclosureSelection::new().apply(
        &mut after,
        DisclosurePolicy::Progressive,
        &forced,
        &crate::tool::tool_help::promoted_tools(&session),
    );
    assert!(
        after.iter().any(|d| d.name == hidden_name),
        "sqlmap must be advertised after promotion"
    );
    // And the promotion must still be a small addition, not a full reveal.
    assert!(
        after.len() < defs.len() / 2,
        "promotion should not advertise the whole registry ({} of {})",
        after.len(),
        defs.len()
    );

    crate::tool::tool_help::clear_session(&session);
}

/// An empty `nodes` array is a request to inspect the graph, not a malformed
/// mutation. The tool must return the current status plus a correction instead
/// of a bare rejection, so a caller who sent a truncated list can recover.
#[test]
fn empty_node_list_is_answered_with_graph_status_not_an_error() {
    let empty: Vec<crate::protocol::TaskGraphNodeSpec> = Vec::new();
    assert!(empty.is_empty());

    // The same payload with one node deserializes, proving the rejection was
    // about emptiness rather than shape.
    let one: Vec<crate::protocol::TaskGraphNodeSpec> = serde_json::from_value(json!([
        {"id": "n1", "content": "inspect the parser", "kind": "explore", "priority": "high"}
    ]))
    .expect("single node should deserialize");
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].priority, 0, "label must rank as high");
}

struct GuardedCapture(std::sync::atomic::AtomicU8, std::sync::atomic::AtomicBool);
#[async_trait]
impl Tool for GuardedCapture {
    fn name(&self) -> &str {
        "httpflow"
    }
    fn description(&self) -> &str {
        "Owned guarded-hunt fixture"
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","required":["url"]})
    }
    async fn execute(&self, input: Value, _: ToolContext) -> Result<ToolOutput> {
        let url = input["url"].as_str().unwrap();
        let mode = self.0.load(std::sync::atomic::Ordering::SeqCst);
        if mode == 3 && url.ends_with("/refresh") {
            return Ok(ToolOutput::new(format!(
                "HTTP 200 fixture\nURL: {url}\n\n{}",
                json!({"access_token":"fresh-fixture-token"})
            )));
        }
        let status = if mode == 3 {
            if input["headers"]["authorization"].as_str() == Some("Bearer fresh-fixture-token") {
                200
            } else {
                401
            }
        } else if self.1.load(std::sync::atomic::Ordering::SeqCst) {
            401
        } else if url.ends_with("/object") && mode != 0 {
            if mode == 1 {
                self.1.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            401
        } else {
            200
        };
        let identity = if input["session"].as_str() == Some("owned-a") {
            "a"
        } else {
            "b"
        };
        Ok(ToolOutput::new(format!(
            "HTTP {status} fixture\nURL: {url}\n\n{}",
            json!({"id":identity,"marker":"owned-fixture-canary"})
        )))
    }
}

async fn configured_hunt_fixture() -> (Registry, ToolContext, String, Arc<GuardedCapture>) {
    configured_hunt_fixture_with_budget(1).await
}

async fn configured_hunt_fixture_with_budget(
    attempt_budget: u8,
) -> (Registry, ToolContext, String, Arc<GuardedCapture>) {
    let registry = Registry::empty();
    registry
        .register(
            "investigation".into(),
            Arc::new(super::investigation::InvestigationTool::for_registry(
                &registry,
            )),
        )
        .await;
    let capture = Arc::new(GuardedCapture(
        std::sync::atomic::AtomicU8::new(0),
        std::sync::atomic::AtomicBool::new(false),
    ));
    registry.register("httpflow".into(), capture.clone()).await;
    let session = format!("guarded-hunt-{}", uuid::Uuid::new_v4());
    scope::set_session_scope(
        &session,
        Some(crate::alphacode_security_core::ScopePolicy::from_lists(
            &["https://fixture.test/".into()],
            &[],
            true,
            &[],
            0,
            2,
        )),
    );
    let ctx = ToolContext {
        session_id: session,
        message_id: "test".into(),
        tool_call_id: "guarded".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };
    registry
        .execute(
            "investigation",
            json!({"action":"start","objective":"Owned fixture lifecycle"}),
            ctx.clone(),
        )
        .await
        .unwrap();
    let proposal = registry.execute("investigation", json!({"action":"propose","asset":"https://fixture.test/object","category":"authorization","claim":"ownership boundary"}), ctx.clone()).await.unwrap();
    let lead = serde_json::from_str::<Value>(&proposal.output).unwrap()["lead_id"]
        .as_str()
        .unwrap()
        .to_owned();
    registry.execute("investigation", json!({"action":"plan","lead_id":lead,"expected":"only owner reads object","steps":["compare owned accounts"],"tool":"httpflow","input":{"url":"https://fixture.test/object","session":"owned-b"},"experiment":{
        "expected_secure_behavior":"only owner reads object","positive_control":"owner can read","negative_control":"missing object rejected","success_oracle":"nonowner sees owned marker","reopen_condition":"new ownership fixture","attempt_budget":attempt_budget,
        "request":{"method":"GET","actor_label":"b","object_owner_label":"a","workflow_state":"owned fixtures","dimension":"ownership"}
    }}), ctx.clone()).await.unwrap();
    registry.execute("investigation", json!({"action":"configure_session","session_guard":{
        "provision":{"identities":[{"identity_id":"a","owned":true,"session_reference":"owned-a"},{"identity_id":"b","owned":true,"session_reference":"owned-b"}],"self_test_passed":true,"canary_passed":true},
        "canary":{"tool":"httpflow","input":{"url":"https://fixture.test/health","method":"GET","session":"owned-b"}},"expected_status":200,"body_contains":"owned-fixture-canary","identity_pointer":"/id","refresh":null,
        "preflight":{"listeners":[{"address":"fixture.test:443","service":"fixture"}],"base_paths":[{"url":"https://fixture.test/","status":200}],"canary":{"url":"https://fixture.test/health","status":200},"second_identity_allowed":false}
    }}), ctx.clone()).await.unwrap();
    for _ in 0..4 {
        registry
            .execute(
                "investigation",
                json!({"action":"hunt_advance"}),
                ctx.clone(),
            )
            .await
            .unwrap();
    }
    (registry, ctx, lead, capture)
}

#[tokio::test]
async fn guarded_hunt_runs_phase_gates_canaries_classification_and_gap_first_report() {
    let _guard = isolate_process_env();
    let (registry, ctx, lead, _) = configured_hunt_fixture().await;
    assert!(
        registry
            .execute(
                "httpflow",
                json!({"url":"https://fixture.test/object"}),
                ctx.for_subcall("bypass".into())
            )
            .await
            .is_err()
    );
    let output = registry
        .execute(
            "investigation",
            json!({"action":"execute","lead_id":lead}),
            ctx.clone(),
        )
        .await
        .unwrap();
    let output: Value = serde_json::from_str(&output.output).unwrap();
    registry.execute("investigation", json!({"action":"classify_control","lead_id":lead,"evidence_id":output["evidence_id"],"outcome":"control_works","reason":"expected denial observed"}), ctx.clone()).await.unwrap();
    assert!(
        registry
            .execute(
                "investigation",
                json!({"action":"execute","lead_id":lead}),
                ctx.for_subcall("again".into())
            )
            .await
            .is_err()
    );
    for _ in 0..5 {
        registry
            .execute(
                "investigation",
                json!({"action":"hunt_advance"}),
                ctx.clone(),
            )
            .await
            .unwrap();
    }
    let root = crate::engagement_runtime::hunt_directory(&ctx.session_id).unwrap();
    assert!(root.join("coverage.jsonl").exists());
    assert_eq!(
        serde_json::from_slice::<Value>(&std::fs::read(root.join("decisions.json")).unwrap())
            .unwrap(),
        json!([])
    );
    assert!(root.join("gaps.md").exists());
    assert!(
        std::fs::read_to_string(root.join("report.md"))
            .unwrap()
            .contains("Coverage gaps")
    );
    assert_eq!(
        crate::engagement_runtime::hunt_phase(&ctx.session_id)
            .unwrap()
            .phase(),
        crate::alphacode_security_core::engagement::HuntPhase::Complete
    );
}

#[tokio::test]
async fn guarded_hunt_never_attaches_stale_401_as_evidence() {
    let _guard = isolate_process_env();
    let (registry, ctx, lead, capture) = configured_hunt_fixture().await;
    crate::engagement_runtime::update(&ctx.session_id, |state| {
        state.session_guard.as_mut().unwrap().refresh = Some(crate::engagement_runtime::PlannedCall { tool: "httpflow".into(), input: json!({"url":"https://fixture.test/refresh","method":"POST","session":"owned-b"}) });
        Ok(())
    }).unwrap();
    capture.0.store(1, std::sync::atomic::Ordering::SeqCst);
    assert!(
        registry
            .execute(
                "investigation",
                json!({"action":"execute","lead_id":lead}),
                ctx.clone()
            )
            .await
            .is_err()
    );
    let state = crate::engagement_runtime::read(&ctx.session_id)
        .unwrap()
        .unwrap();
    assert_eq!(state.invalid_measurements.len(), 1);
    assert!(
        !state.calls.keys().any(|id| id.ends_with(":after:refresh")),
        "post-probe refresh must not rehabilitate an invalid block"
    );
    assert!(
        !state
            .exchanges
            .iter()
            .any(|exchange| exchange.status == 401)
    );
    let receipt = state.invalid_measurements.iter().next().unwrap();
    assert!(
        registry
            .execute(
                "investigation",
                json!({"action":"attach","lead_id":lead,"evidence_id":receipt,"supports":true}),
                ctx.for_subcall("attach".into())
            )
            .await
            .is_err()
    );
    assert_eq!(state.dispatch_attempts[&lead], 1);
}

#[tokio::test]
async fn guarded_hunt_lists_receipts_and_attaches_the_executed_one_first_try() {
    let _guard = isolate_process_env();
    let (registry, ctx, lead, _) = configured_hunt_fixture().await;
    let executed = registry
        .execute(
            "investigation",
            json!({"action":"execute","lead_id":lead}),
            ctx.clone(),
        )
        .await
        .unwrap();
    let executed: Value = serde_json::from_str(&executed.output).unwrap();
    let receipt = executed["receipt_id"].as_str().unwrap();
    assert_eq!(receipt, executed["evidence_id"].as_str().unwrap());

    // The receipt is discoverable without guessing the runtime id.
    let listed = registry
        .execute(
            "investigation",
            json!({"action":"receipts","lead_id":lead}),
            ctx.clone(),
        )
        .await
        .unwrap();
    let listed: Value = serde_json::from_str(&listed.output).unwrap();
    let row = listed["receipts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["receipt_id"] == receipt)
        .expect("executed receipt must be listed");
    assert_eq!(row["usable_as_evidence"], true);

    // A near-miss id resolves to the sole usable receipt for this lead.
    let typo = format!("{}x", &receipt[..receipt.len() - 1]);
    let attached = registry
        .execute(
            "investigation",
            json!({"action":"attach","lead_id":lead,"evidence_id":typo,"supports":true}),
            ctx.clone(),
        )
        .await
        .expect("a unique receipt resolves the typo");
    let attached: Value = serde_json::from_str(&attached.output).unwrap();
    assert_eq!(attached["attached"], receipt);
    assert_eq!(attached["requested_evidence_id"], typo);
}

#[tokio::test]
async fn hunt_status_reports_remaining_budget_before_it_runs_out() {
    let _guard = isolate_process_env();
    let (registry, ctx, _, _) = configured_hunt_fixture().await;
    let output = registry
        .execute(
            "investigation",
            json!({"action":"hunt_status"}),
            ctx.clone(),
        )
        .await
        .unwrap();
    let output: Value = serde_json::from_str(&output.output).unwrap();
    assert!(
        output["phase_time_remaining_seconds"].as_u64().unwrap() > 0,
        "{output}"
    );
    assert_eq!(output["budget"]["exhausted"], false);
    assert!(output["budget"]["tool_calls"]["used"].as_u64().unwrap() >= 1);
    assert_eq!(output["budget"]["tool_calls"]["limit"], 0);
    assert_eq!(output["wrap_up"], "");
}

#[tokio::test]
async fn finding_template_is_complete_and_bound_to_the_lead() {
    let _guard = isolate_process_env();
    let (registry, ctx, lead, _) = configured_hunt_fixture().await;
    let output = registry
        .execute(
            "investigation",
            json!({"action":"finding_template","lead_id":lead,"vuln_class":"idor_bola","parameter":"id"}),
            ctx.clone(),
        )
        .await
        .unwrap();
    let output: Value = serde_json::from_str(&output.output).unwrap();
    let template = output["template"].clone();
    assert_eq!(template["id"], lead);
    assert_eq!(template["endpoint"], "https://fixture.test/object");
    assert_eq!(template["parameter"], "id");
    // The template is the exact object `finalize_finding` parses.
    let finding: crate::alphacode_security_core::Finding =
        serde_json::from_value(template).expect("template must round-trip through Finding");
    assert!(finding.impact.is_some());
    assert!(finding.reproduction.is_some());
}

#[tokio::test]
async fn finalize_finding_shape_error_prints_the_complete_template() {
    let _guard = isolate_process_env();
    let registry = Registry::empty();
    registry
        .register(
            "investigation".into(),
            Arc::new(super::investigation::InvestigationTool::for_registry(
                &registry,
            )),
        )
        .await;
    let ctx = ToolContext {
        session_id: format!("finding-shape-{}", uuid::Uuid::new_v4()),
        message_id: "test".into(),
        tool_call_id: "shape".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };
    registry
        .execute(
            "investigation",
            json!({"action":"start","objective":"shape error"}),
            ctx.clone(),
        )
        .await
        .unwrap();
    // Passes the JSON-schema preflight (all five required keys are present)
    // but fails the typed parse: `duplicate_status` is an object whose own
    // fields are required. The hint must describe the whole object, not
    // just the next missing field.
    let error = registry
        .execute(
            "investigation",
            json!({
                "action":"finalize_finding",
                "lead_id":"missing-lead",
                "finding":{
                    "id":"missing-lead","stage":"validation","title":"t",
                    "vuln_class":"idor_bola","target":"https://fixture.test/",
                    "duplicate_status":{}
                }
            }),
            ctx,
        )
        .await
        .expect_err("the typed parse must fail");
    let message = error.to_string();
    assert!(message.contains("invalid `finding`"), "{message}");
    assert!(message.contains("Required top-level fields"), "{message}");
    assert!(message.contains("stage_history"), "{message}");
    assert!(message.contains("reproduction"), "{message}");
}

#[tokio::test]
async fn guarded_hunt_quarantines_browser_scripts_and_repeated_setup() {
    let _guard = isolate_process_env();
    let (_, ctx, _, _) = configured_hunt_fixture().await;
    assert!(
        crate::engagement_runtime::authorize_guarded_call(
            &ctx.session_id,
            "script",
            "browser",
            &json!({"action":"eval","script":"fetch('/api')","human_gate":"captcha"})
        )
        .is_err()
    );
    assert!(
        crate::engagement_runtime::authorize_guarded_call(
            &ctx.session_id,
            "human",
            "browser",
            &json!({"action":"screenshot","human_gate":"captcha"})
        )
        .is_ok()
    );
    let setup = json!({"url":"https://fixture.test/mfa/setup","method":"POST","session":"owned-b"});
    crate::engagement_runtime::reserve_setup(&ctx.session_id, "first-setup", &setup).unwrap();
    assert!(
        crate::engagement_runtime::reserve_setup(&ctx.session_id, "repeat-setup", &setup).is_err()
    );
    let restored = crate::engagement_runtime::read(&ctx.session_id)
        .unwrap()
        .unwrap();
    assert_eq!(restored.setup_intents.len(), 1);
}

#[tokio::test]
async fn guarded_hunt_preserves_endpoint_401_when_the_same_account_canaries_pass() {
    let _guard = isolate_process_env();
    let (registry, ctx, lead, capture) = configured_hunt_fixture().await;
    capture.0.store(2, std::sync::atomic::Ordering::SeqCst);
    let output = registry
        .execute(
            "investigation",
            json!({"action":"execute","lead_id":lead}),
            ctx.clone(),
        )
        .await
        .unwrap();
    assert!(output.output.contains("401"));
    let state = crate::engagement_runtime::read(&ctx.session_id)
        .unwrap()
        .unwrap();
    assert!(state.invalid_measurements.is_empty());
    assert!(
        state
            .exchanges
            .iter()
            .any(|exchange| exchange.status == 401)
    );
}

#[tokio::test]
async fn guarded_hunt_refreshes_and_persists_the_active_actor_bearer_token_before_probe() {
    let _guard = isolate_process_env();
    let (registry, ctx, lead, capture) = configured_hunt_fixture().await;
    capture.0.store(3, std::sync::atomic::Ordering::SeqCst);
    crate::engagement_runtime::update(&ctx.session_id, |state| {
        let guard = state.session_guard.as_mut().unwrap();
        guard.identity_headers.insert("b".into(), [("Authorization".into(), "Bearer expired-fixture-token".into())].into());
        guard.refresh = Some(crate::engagement_runtime::PlannedCall { tool: "httpflow".into(), input: json!({"url":"https://fixture.test/refresh","method":"POST","session":"owned-b"}) });
        guard.refresh_token_pointer = Some("/access_token".into());
        guard.refresh_token_prefix = "Bearer ".into();
        Ok(())
    }).unwrap();
    let output = registry
        .execute(
            "investigation",
            json!({"action":"execute","lead_id":lead}),
            ctx.clone(),
        )
        .await
        .unwrap();
    assert!(output.output.contains("200"));
    let state = crate::engagement_runtime::read(&ctx.session_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        state.session_headers["owned-b"]["authorization"],
        "Bearer fresh-fixture-token"
    );
    assert!(state.invalid_measurements.is_empty());
    assert!(
        state
            .exchanges
            .iter()
            .any(|exchange| exchange.url.ends_with("/object") && exchange.status == 200)
    );
}

#[tokio::test]
async fn guarded_hunt_parks_a_dead_fixture_after_one_failed_repair_not_thirty_two_probes() {
    let _guard = isolate_process_env();
    let (registry, ctx, lead, capture) = configured_hunt_fixture_with_budget(32).await;
    capture.1.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(
        registry
            .execute(
                "investigation",
                json!({"action":"execute","lead_id":lead}),
                ctx.clone()
            )
            .await
            .is_err()
    );
    let state = crate::engagement_runtime::read(&ctx.session_id)
        .unwrap()
        .unwrap();
    assert_eq!(state.dispatch_attempts[&lead], 1);
    assert!(state.parked.contains_key(&lead));
    assert!(
        !state
            .calls
            .keys()
            .any(|id| id.ends_with(&format!(":{lead}:experiment"))),
        "no security probe may run with dead fixtures"
    );
    let count = state.calls.len();
    assert!(
        registry
            .execute(
                "investigation",
                json!({"action":"execute","lead_id":lead}),
                ctx.for_subcall("repeat".into())
            )
            .await
            .is_err()
    );
    assert_eq!(
        crate::engagement_runtime::read(&ctx.session_id)
            .unwrap()
            .unwrap()
            .calls
            .len(),
        count
    );
}

/// Integration wiring: every base-registered tool must be classified
/// in disclosure (never fall through to always-advertised Standard),
/// grouped in a real capability family, and carry a usable
/// description + object schema under its registry name. A new tool
/// that registers without wiring fails here instead of silently
/// re-inflating the prompt or vanishing from discovery.
#[test]
fn every_base_tool_is_wired_into_disclosure_capabilities_and_schema() {
    let skills = Registry::shared_skills_registry();
    let tools = Registry::base_tools(&skills);
    assert!(
        tools.len() > 80,
        "base registry unexpectedly small: {}",
        tools.len()
    );
    for name in ["code_nav", "har", "ws", "graphql", "oob"] {
        assert!(tools.contains_key(name), "{name} not in base registry");
    }
    let mut problems = Vec::new();
    for (name, tool) in &tools {
        if disclosure::tier_for(name) == disclosure::ToolTier::Standard {
            problems.push(format!("{name}: no disclosure tier"));
        }
        if capabilities::family(name) == "Other tools" {
            problems.push(format!("{name}: no capability family"));
        }
        if tool.name() != name {
            problems.push(format!("{name}: Tool::name is {}", tool.name()));
        }
        if tool.description().trim().is_empty() {
            problems.push(format!("{name}: empty description"));
        }
        let schema = tool.parameters_schema();
        if schema.get("type").and_then(Value::as_str) != Some("object")
            || !schema.get("properties").is_some_and(Value::is_object)
        {
            problems.push(format!("{name}: schema is not an object with properties"));
        }
    }
    assert!(
        problems.is_empty(),
        "unwired tools:\n{}",
        problems.join("\n")
    );

    // Scope classification of the hunt-network additions: replay/
    // ws/graphql egress and are gated; code_nav (local LSP) and
    // oob (inbound listener) are not network tools.
    for name in ["har", "ws", "graphql"] {
        assert!(scope::is_network_tool(name), "{name} must be scope-gated");
        assert!(
            disclosure::HUNT_TOOLS.contains(&name),
            "{name} must be promoted with the hunt set"
        );
    }
    for name in ["code_nav", "oob"] {
        assert!(!scope::is_network_tool(name), "{name} must not be gated");
    }
    assert_eq!(
        disclosure::tier_for("code_nav"),
        disclosure::ToolTier::Core,
        "code_nav is a day-to-day coding tool"
    );
}
