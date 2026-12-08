//! Phase 2 proof tests (10/10 verification program).
//!
//! Each test exercises a previously shipped fix through the crate's *public*
//! API and asserts the behaviour the fix introduced — behaviour the pre-fix
//! code did not have (see the Phase 2 report for the per-item old-tree
//! evidence). Tests that need crate-private internals live in the modules
//! themselves; everything here runs against the public surface only, so it
//! also guards against the fixes becoming unreachable from outside the crate.
//!
//! Run with: `cargo test --test phase2_proof`

use alphacode::alphacode_base::browser::{
    PINNED_BRIDGE_ASSET_SHA256, pinned_bridge_asset_sha256, verify_bridge_asset,
    verify_bridge_asset_with_pin,
};
use alphacode::alphacode_base::gateway::validate_gateway_bind;
use alphacode::alphacode_base::skill::dynamic_context_permitted;
use alphacode::alphacode_base::todo::{
    GateObservation, GateObservationKind, clear_session_state, copy_session_state,
    load_gate_observations, load_goals, load_plan, load_session_state, load_todos,
    restore_session_state, save_gate_observations, save_goals, save_plan, save_todos, todos_exist,
};
use alphacode::alphacode_command_risk::{
    GateOutcome, Justification, RiskAssessment, RiskFinding, RiskLevel, gate,
};
use alphacode::alphacode_notify_email::{
    extract_permission_id, parse_permission_reply, sender_matches_configured,
};
use alphacode::alphacode_task_types::{TodoGoal, TodoItem, TodoPlan};

// ---------------------------------------------------------------------------
// Browser bridge download SHA-256 (review-28 #5): fail closed with no pin.
// ---------------------------------------------------------------------------

#[test]
fn bridge_asset_verification_fails_closed_without_a_pin() {
    // The in-tree pin table carries the real browser-bridge release digests
    // (each verified against the release's own checksums), so it is no longer
    // empty. Every entry must be a well-formed lowercase SHA-256 — an empty or
    // truncated row would make a pin that can never match, which is as bad as
    // a fabricated one — and any asset that is *not* pinned must still fail
    // closed.
    assert!(
        !PINNED_BRIDGE_ASSET_SHA256.is_empty(),
        "the bridge pin table must carry the real release digests"
    );
    for (name, digest) in PINNED_BRIDGE_ASSET_SHA256 {
        assert!(
            digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
            "pin for {name} must be a 64-character SHA-256 hex digest, got {digest:?}"
        );
    }
    let asset = "phase2-proof-asset";
    assert_eq!(pinned_bridge_asset_sha256(asset), None);
    let error = verify_bridge_asset(asset, b"downloaded bytes")
        .expect_err("an asset with no pinned digest must be refused");
    assert!(error.to_string().contains("no pinned SHA-256"), "{error}");
    let error = verify_bridge_asset_with_pin(asset, b"downloaded bytes", None)
        .expect_err("an explicit missing pin must be refused");
    assert!(error.to_string().contains("no pinned SHA-256"), "{error}");
}

#[test]
fn bridge_asset_verification_accepts_only_the_pinned_digest() {
    use sha2::{Digest, Sha256};
    let bytes = b"the real bridge binary";
    let digest = hex::encode(Sha256::digest(bytes));
    verify_bridge_asset_with_pin("asset", bytes, Some(&digest))
        .expect("bytes matching the pin must verify");
    // The pin is normalised, so an upper-case digest still matches.
    verify_bridge_asset_with_pin("asset", bytes, Some(&digest.to_uppercase()))
        .expect("pin comparison must be case-insensitive");
    let error = verify_bridge_asset_with_pin("asset", b"tampered bytes", Some(&digest))
        .expect_err("bytes that differ from the pin must be refused");
    assert!(error.to_string().contains("SHA-256 mismatch"), "{error}");
    let error = verify_bridge_asset_with_pin("asset", bytes, Some("not-a-digest"))
        .expect_err("a malformed pin must be refused");
    assert!(error.to_string().contains("malformed"), "{error}");
}

// ---------------------------------------------------------------------------
// Gateway bind validation (review-28 #6): what shipped is loopback-only —
// a non-loopback bind is rejected unless a TLS listener exists. The gateway
// has no TLS listener today and `run_gateway` passes `tls_enabled = false`,
// so in practice every non-loopback bind is refused at startup. (The Phase 2
// program asked for "TLS required for non-loopback"; the shipped behaviour
// is the stricter rejection, and this test records exactly that.)
// ---------------------------------------------------------------------------

#[test]
fn gateway_bind_validation_matches_the_shipped_loopback_only_policy() {
    assert!(validate_gateway_bind("127.0.0.1:8765", false).is_ok());
    assert!(validate_gateway_bind("127.0.0.1", false).is_ok());
    assert!(validate_gateway_bind("[::1]:8765", false).is_ok());
    let error = validate_gateway_bind("0.0.0.0:8765", false)
        .expect_err("a non-loopback bind without TLS must be refused");
    assert!(error.to_string().contains("non-loopback"), "{error}");
    assert!(validate_gateway_bind("192.0.2.10:8765", false).is_err());
    // The TLS escape hatch exists in the signature for the day a TLS
    // listener lands; no current call site passes `true`.
    assert!(validate_gateway_bind("0.0.0.0:8765", true).is_ok());
}

// ---------------------------------------------------------------------------
// Destructive-command gate tiers (review-28 #3), asserted exactly as
// SECURITY.md describes them: catastrophic is never unlocked; a Confirm
// command naming a concrete outside target is held until re-issued with a
// substantive justification (or a headless opt-in); a target-less Confirm
// and Safe/Low commands run without a prompt.
// ---------------------------------------------------------------------------

fn assessment(level: RiskLevel, target: Option<&str>) -> RiskAssessment {
    RiskAssessment {
        level,
        findings: vec![RiskFinding {
            level,
            reason: "phase2 proof finding".to_string(),
            target: target.map(str::to_string),
        }],
    }
}

fn justification(text: Option<&str>) -> Justification {
    Justification {
        text: text.map(str::to_string),
    }
}

#[test]
fn destructive_gate_tiers_match_security_md() {
    // The prompt tier must not be pre-answered by the environment this test
    // happens to run in.
    // SAFETY: this test binary does not read the variable anywhere else, and
    // removing it only ever makes the gate stricter for this process.
    unsafe { std::env::remove_var("ALPHACODE_ALLOW_DESTRUCTIVE_CONFIRM") };

    for level in [RiskLevel::Safe, RiskLevel::Low] {
        assert_eq!(
            gate(&assessment(level, Some("/tmp/x")), &justification(None)),
            GateOutcome::Allow,
            "{level:?} must run immediately"
        );
    }

    let targeted_confirm = assessment(RiskLevel::Confirm, Some("/home/user/notes.txt"));
    assert!(
        matches!(
            gate(&targeted_confirm, &justification(None)),
            GateOutcome::Prompt { .. }
        ),
        "a targeted Confirm with no justification must be held"
    );
    assert!(
        matches!(
            gate(&targeted_confirm, &justification(Some("yes"))),
            GateOutcome::Prompt { .. }
        ),
        "a bare affirmation must not answer the prompt"
    );
    assert_eq!(
        gate(
            &targeted_confirm,
            &justification(Some(
                "the user asked me to remove the stale export before regenerating it"
            )),
        ),
        GateOutcome::Allow,
        "a substantive justification must release the held command"
    );

    assert_eq!(
        gate(&assessment(RiskLevel::Confirm, None), &justification(None)),
        GateOutcome::Allow,
        "a Confirm verdict with no concrete target must not prompt (SECURITY.md)"
    );

    assert!(
        matches!(
            gate(
                &assessment(RiskLevel::Catastrophic, Some("/home/user")),
                &justification(Some(
                    "the user explicitly asked for this in the request I am serving"
                )),
            ),
            GateOutcome::Deny { .. }
        ),
        "no justification may unlock the catastrophic tier"
    );
}

// ---------------------------------------------------------------------------
// Todo / goal / plan session state (PR #90): clear, fork-copy and
// snapshot-restore share one lifecycle across every component — the pre-fix
// clear removed only the todo list and left goals and plan behind.
// ---------------------------------------------------------------------------

fn proof_home() -> &'static std::path::Path {
    static HOME: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    let dir = HOME.get_or_init(|| {
        let dir = tempfile::tempdir().expect("create phase2 proof home");
        // SAFETY: set once for this test binary, before any todo storage is
        // touched; every test in this file that uses todo storage shares
        // this home and isolates itself with unique session ids.
        unsafe { std::env::set_var("ALPHACODE_HOME", dir.path()) };
        dir
    });
    dir.path()
}

fn sample_todo(id: &str, content: &str) -> TodoItem {
    TodoItem {
        id: id.to_string(),
        content: content.to_string(),
        status: "pending".to_string(),
        priority: "high".to_string(),
        ..Default::default()
    }
}

#[test]
fn todo_state_clear_copy_and_restore_cover_every_component() {
    proof_home();
    let source = "phase2-proof-source";
    let fork = "phase2-proof-fork";

    save_todos(source, &[sample_todo("todo-1", "carry this forward")]).unwrap();
    save_goals(
        source,
        &[TodoGoal {
            closed_feedback_loop: Some(75),
            ..Default::default()
        }],
    )
    .unwrap();
    save_plan(
        source,
        &TodoPlan {
            user_intention: Some("carry the plan forward".to_string()),
            ..Default::default()
        },
    )
    .unwrap();
    save_gate_observations(
        source,
        &[GateObservation {
            kind: GateObservationKind::IntentUnderstanding,
            group: None,
            score: Some(80),
        }],
    )
    .unwrap();

    // Fork: the copy must carry the full state, not just the todo list.
    copy_session_state(source, fork).unwrap();
    let forked = load_session_state(fork).unwrap();
    assert_eq!(forked.todos.len(), 1);
    assert_eq!(forked.todos[0].content, "carry this forward");
    assert_eq!(forked.goals.len(), 1);
    assert_eq!(forked.goals[0].closed_feedback_loop, Some(75));
    assert_eq!(
        forked.plan.user_intention.as_deref(),
        Some("carry the plan forward")
    );
    assert_eq!(forked.gate_observations.len(), 1);

    // Rewind: restoring a snapshot replaces whatever the session did next.
    let snapshot = load_session_state(fork).unwrap();
    save_todos(fork, &[sample_todo("todo-2", "abandoned timeline")]).unwrap();
    save_plan(fork, &TodoPlan::default()).unwrap();
    restore_session_state(fork, &snapshot).unwrap();
    let restored = load_session_state(fork).unwrap();
    assert_eq!(restored.todos.len(), 1);
    assert_eq!(restored.todos[0].id, "todo-1");
    assert_eq!(
        restored.plan.user_intention.as_deref(),
        Some("carry the plan forward")
    );

    // Clear: every component goes, not only the todo list.
    clear_session_state(fork).unwrap();
    assert!(!todos_exist(fork).unwrap());
    assert!(load_todos(fork).unwrap().is_empty());
    assert!(load_goals(fork).unwrap().is_empty());
    assert_eq!(load_plan(fork).unwrap(), TodoPlan::default());
    assert!(load_gate_observations(fork).unwrap().is_empty());

    // The source session is untouched by the fork's lifecycle.
    assert_eq!(load_todos(source).unwrap().len(), 1);
    clear_session_state(source).unwrap();
}

// ---------------------------------------------------------------------------
// Skill dynamic-context gate (review-28 #12): `!cmd` markers in
// project-local skills are blocked unless the operator opted in; skills
// from the user's own global directories are unaffected.
// ---------------------------------------------------------------------------

#[test]
fn skill_dynamic_context_gate_defaults_closed_for_project_local_skills() {
    assert!(
        !dynamic_context_permitted(true, false),
        "project-local skill commands must be blocked by default"
    );
    assert!(
        dynamic_context_permitted(true, true),
        "the explicit operator opt-in must open the gate"
    );
    assert!(
        dynamic_context_permitted(false, false),
        "non-project-local skills must not be gated"
    );
    assert!(dynamic_context_permitted(false, true));
}

// ---------------------------------------------------------------------------
// Email permission replies (review-28 #9): whole-token parsing (a substring
// match used to approve on "booking", "look", "token", …) and the sender
// check that ties a reply to the configured address.
// ---------------------------------------------------------------------------

#[test]
fn permission_reply_parsing_is_whole_word_and_deny_wins() {
    for not_an_approval in [
        "booking confirmed for Friday",
        "look into it when you can",
        "token expired, request a new one",
        "noted, thanks",
        "",
    ] {
        let (approved, _) = parse_permission_reply(not_an_approval);
        assert!(!approved, "{not_an_approval:?} must not approve");
    }
    for approval in ["ok", "Approve", "yes please", "go ahead", "lgtm"] {
        let (approved, _) = parse_permission_reply(approval);
        assert!(approved, "{approval:?} must approve");
    }
    let (approved, _) = parse_permission_reply("ok — actually no, stop");
    assert!(!approved, "any deny token must win over an approve token");
    assert_eq!(
        extract_permission_id("re: approve req_9f2 for the deploy"),
        Some("req_9f2".to_string())
    );
}

#[test]
fn permission_reply_sender_must_be_the_configured_address() {
    assert!(sender_matches_configured(
        "Owner <owner@example.com>",
        "owner@example.com"
    ));
    assert!(sender_matches_configured(
        "OWNER@EXAMPLE.COM",
        "owner@example.com"
    ));
    assert!(!sender_matches_configured(
        "Mallory <mallory@evil.test>",
        "owner@example.com"
    ));
    assert!(!sender_matches_configured(
        "owner@example.com.evil.test",
        "owner@example.com"
    ));
    assert!(!sender_matches_configured(
        "not an address",
        "owner@example.com"
    ));
}

// ---------------------------------------------------------------------------
// Background task files (review-28 #16): the task directory is owner-only
// (0700) and the output and status files the manager writes are 0600, so
// captured command output — which can contain secrets — is never left
// world-readable.
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[tokio::test]
async fn background_task_files_are_owner_only() {
    use alphacode::alphacode_base::background::BackgroundTaskManager;
    use alphacode::alphacode_tool_types::ToolOutput;
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &std::path::Path) -> u32 {
        std::fs::metadata(path)
            .unwrap_or_else(|e| panic!("stat {}: {e}", path.display()))
            .permissions()
            .mode()
            & 0o777
    }

    let dir = tempfile::tempdir().unwrap();
    let task_dir = dir.path().join("bg-tasks");
    let manager = BackgroundTaskManager::with_output_dir(task_dir.clone());
    let handle = tokio::spawn(async {
        Ok(ToolOutput {
            output: "phase2 proof output".to_string(),
            title: None,
            metadata: None,
            images: Vec::new(),
        })
    });
    let info = manager.adopt("bash", "phase2-proof-session", handle).await;

    // Wait for the completion write to land (status file reaches a terminal
    // state) before asserting modes, so the check reads the finished state.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let status = std::fs::read_to_string(&info.status_file).unwrap_or_default();
        // Match the `"status"` *field*, not a substring of the whole document:
        // the initial Running record already contains `"completed_at": null`,
        // so a bare `contains("completed")` succeeds on the first read and the
        // assertions below run before the monitor has written the output file.
        let is_terminal = serde_json::from_str::<serde_json::Value>(&status)
            .ok()
            .and_then(|value| {
                value
                    .get("status")
                    .and_then(serde_json::Value::as_str)
                    .map(|status| matches!(status, "completed" | "failed" | "superseded"))
            })
            .unwrap_or(false);
        if is_terminal {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "background task did not finish; last status: {status}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    assert_eq!(mode(&task_dir), 0o700, "task dir must be owner-only");
    assert_eq!(
        mode(&info.output_file),
        0o600,
        "task output must be owner-only"
    );
    assert_eq!(
        mode(&info.status_file),
        0o600,
        "task status must be owner-only"
    );
    assert_eq!(
        manager.output(&info.task_id).await.as_deref(),
        Some("phase2 proof output")
    );
}
