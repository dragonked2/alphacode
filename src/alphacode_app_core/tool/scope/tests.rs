use super::*;

/// Serialize the tests that read [`GLOBAL_IN_FLIGHT`] as an absolute value.
///
/// The counter is process-global by design — that *is* the ceiling — so any
/// other test holding a permit concurrently shifts it, and an assertion of
/// the form "counter == 1" then fails on a busy machine while the code under
/// test is correct. Only the tests that treat it as a total need this; the
/// relative-delta assertions are already stable.
static PERMIT_COUNT_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Serializes tests that make assertions about how many permits are live.
///
/// [`GLOBAL_IN_FLIGHT`] is process-wide, so two admission tests running on
/// separate threads observe each other's permits and any absolute or
/// delta assertion becomes a coin flip. A `tokio` mutex (unlike the std one
/// above) can be held across `.await`, which is what the async admission
/// tests need; the synchronous permit tests take it with `blocking_lock`.
static ADMISSION_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[test]
fn sync_tests_can_serialize_with_async_admission_tests() {
    // Documents that the async lock is usable from a synchronous test; the
    // permit tests rely on this to avoid observing a concurrent admission.
    let _guard = ADMISSION_TEST_LOCK.blocking_lock();
}

fn lock_permit_counts_for_tests() -> std::sync::MutexGuard<'static, ()> {
    PERMIT_COUNT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Restore the process-global in-flight counter when a test finishes.
///
/// [`GLOBAL_IN_FLIGHT`] is process state, not test state. A test that takes a
/// slot through the raw [`acquire_global_slot`] helper (rather than through a
/// `NetworkPermit`) must hand it back, or the counter only ever grows. Once
/// it exceeds a later test's small configured ceiling, that test waits out the
/// full `GLOBAL_SLOT_MAX_WAIT` for a slot that can never arrive — a 30-second
/// stall per admission that is indistinguishable from a hang.
///
/// This restores the absolute value rather than subtracting, so it is correct
/// regardless of how many slots the test took.
struct InFlightRestore(usize);

impl Drop for InFlightRestore {
    fn drop(&mut self) {
        GLOBAL_IN_FLIGHT.store(self.0, Ordering::SeqCst);
    }
}

fn policy(in_scope: &[&str], out_of_scope: &[&str], enforce: bool) -> ScopePolicy {
    crate::alphacode_security_core::scope_gate::ScopePolicy::from_lists(
        &in_scope.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        &out_of_scope
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>(),
        enforce,
        &[],
        10,
        5,
    )
}

fn ctx_for(session_id: &str) -> ToolContext {
    ToolContext {
        session_id: session_id.to_string(),
        message_id: "m".to_string(),
        tool_call_id: "t".to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: crate::alphacode_tool_core::ToolExecutionMode::Direct,
    }
}

#[test]
fn no_scope_allows_all() {
    let id = "no-scope-test";
    set_session_scope(id, None);
    assert!(
        enforce_call(
            &ctx_for(id),
            "webfetch",
            &serde_json::json!({"url": "https://example.com"})
        )
        .is_ok()
    );
}

#[test]
fn clear_session_scope_removes_the_entry() {
    // W-04 regression: session entries must not outlive the session.
    let id = "clear-scope-test";
    set_session_scope(id, Some(policy(&["example.com"], &[], true)));
    assert!(session_scope_entry_present(id));
    clear_session_scope(id);
    assert!(!session_scope_entry_present(id));
    assert!(session_scope_policy(id).is_none());
}

#[test]
fn uninstalling_a_scope_that_never_existed_creates_no_entry() {
    // W-04: `set_session_scope(id, None)` for an unknown session is a
    // no-op, not an entry holding `None` for the life of the process.
    let id = "never-installed-scope-test";
    clear_session_scope(id);
    set_session_scope(id, None);
    assert!(!session_scope_entry_present(id));
    assert!(session_scope_policy(id).is_none());
}

#[test]
fn allowed_target_passes() {
    let id = "allowed-test";
    set_session_scope(id, Some(policy(&["example.com"], &[], true)));
    assert!(
        enforce_call(
            &ctx_for(id),
            "webfetch",
            &serde_json::json!({"url": "https://api.example.com/v1"})
        )
        .is_ok()
    );
}

#[test]
fn out_of_scope_target_blocked_with_reason() {
    let id = "blocked-test";
    set_session_scope(id, Some(policy(&["example.com"], &[], true)));
    let err = enforce_call(
        &ctx_for(id),
        "webfetch",
        &serde_json::json!({"url": "https://evil.com/v1"}),
    )
    .unwrap_err();
    assert!(err.contains("Engagement scope block"));
    assert!(err.contains("evil.com"));
}

/// Non-network tools are unaffected even when their arguments contain a URL.
///
/// This previously asserted that `bash` running `curl https://evil.com` was
/// allowed, on the reasoning that `bash` "is not a network tool". That was a
/// scope bypass rather than a property worth preserving: `bash` reaches every
/// scanner and every HTTP client the agent has. The assertion now covers a
/// tool that genuinely cannot open a socket plus a shell command that stays
/// local, while shell egress is covered by
/// `shell_network_segments_are_scope_checked`.
#[test]
fn non_network_tool_not_blocked() {
    let id = "local-tool-test";
    set_session_scope(id, Some(policy(&["example.com"], &[], true)));
    for tool in ["read", "write", "edit", "ls", "alphagrep", "todo"] {
        assert!(
            enforce_call(
                &ctx_for(id),
                tool,
                &serde_json::json!({"path": "notes/evil.com.txt"}),
            )
            .is_ok(),
            "local tool `{tool}` must not be scope-gated"
        );
    }
    assert!(
        enforce_call(
            &ctx_for(id),
            "bash",
            &serde_json::json!({"command": "rg -n 'curl https://evil.com' docs/"})
        )
        .is_ok(),
        "a local shell command that only mentions a URL must not be gated"
    );
}

/// `recon_js` puts bytes on the wire, so a fail-closed engagement must gate it.
///
/// It was absent from the network-tool list while `webfetch` was gated, which
/// meant the bundle miner could reach any host: the gate taxed the honest fetch
/// path and left the newer one open.
#[test]
fn recon_js_is_scope_gated_like_any_other_fetch() {
    let id = "recon-js-scope-test";
    set_session_scope(id, Some(policy(&["example.com"], &[], true)));
    assert!(
        enforce_call(
            &ctx_for(id),
            "recon_js",
            &serde_json::json!({"url": "https://app.example.com/static/main.js"}),
        )
        .is_ok(),
        "an in-scope bundle must be allowed"
    );
    let err = enforce_call(
        &ctx_for(id),
        "recon_js",
        &serde_json::json!({"url": "https://evil.com/static/main.js"}),
    )
    .unwrap_err();
    assert!(err.contains("Engagement scope block"), "{err}");
    assert!(err.contains("evil.com"), "{err}");
    // A page URL (follow_chunks) is the same egress and must be gated too.
    let err = enforce_call(
        &ctx_for(id),
        "recon_js",
        &serde_json::json!({"url": "https://evil.com/app"}),
    )
    .unwrap_err();
    assert!(err.contains("evil.com"), "{err}");
    clear_session_scope(id);
}

#[test]
fn a_list_file_whose_contents_are_out_of_scope_blocks_the_call() {
    // This used to assert the opposite. A recon list file is the most
    // common way a target set reaches a tool, and a gate that only reads
    // inline arguments sees no target at all in it — so the call ran
    // against whatever the file happened to contain.
    let id = "list-file-content-test";
    set_session_scope(id, Some(policy(&["example.com"], &["evil.com"], true)));
    let dir = tempfile::tempdir().expect("tempdir");
    let list = dir.path().join("targets.txt");
    std::fs::write(&list, "# comment\nexample.com\nevil.com\n").expect("write list");

    let err = enforce_call(
        &ctx_for(id),
        "httpx",
        &serde_json::json!({ "list": list.to_string_lossy() }),
    )
    .expect_err("an out-of-scope host inside the list file must block the call");
    assert!(err.contains("evil.com"), "{err}");
}

#[test]
fn a_list_file_with_only_in_scope_targets_is_allowed() {
    let id = "list-file-ok-test";
    set_session_scope(id, Some(policy(&["example.com"], &["evil.com"], true)));
    let dir = tempfile::tempdir().expect("tempdir");
    let list = dir.path().join("targets.txt");
    std::fs::write(&list, "example.com\napi.example.com\n").expect("write list");

    assert!(
        enforce_call(
            &ctx_for(id),
            "httpx",
            &serde_json::json!({ "list": list.to_string_lossy() })
        )
        .is_ok()
    );
}

#[test]
fn an_unreadable_list_file_does_not_block_the_call() {
    // The tool itself will fail on a missing file. Blocking the gate on a
    // file the tool never opens would deny valid calls for the wrong reason.
    let id = "list-file-missing-test";
    set_session_scope(id, Some(policy(&["example.com"], &[], true)));
    assert!(
        enforce_call(
            &ctx_for(id),
            "httpx",
            &serde_json::json!({"list": "definitely-not-here.txt"})
        )
        .is_ok()
    );
}

/// Regression: only the first target used to be checked, so an in-scope
/// host listed first laundered every host after it.
#[test]
fn every_target_in_a_multi_target_call_is_checked() {
    let id = "multi-target-test";
    set_session_scope(id, Some(policy(&["example.com"], &["evil.com"], true)));
    let err = enforce_call(
        &ctx_for(id),
        "httpx",
        &serde_json::json!({"targets": ["example.com", "api.example.com", "evil.com"]}),
    )
    .expect_err("the out-of-scope entry must be caught even behind two allowed ones");
    assert!(err.contains("evil.com"), "{err}");
}

/// Regression: `fail_closed` did not fail closed. `Pending` was allowed, so
/// an unmatched target was permitted precisely when the policy said it must
/// not be.
#[test]
fn fail_closed_denies_a_target_matching_no_rule() {
    let id = "fail-closed-test";
    let p = policy(&["example.com"], &[], true);
    assert!(p.fail_closed, "this policy must actually be fail-closed");
    set_session_scope(id, Some(p));

    let err = enforce_call(
        &ctx_for(id),
        "webfetch",
        &serde_json::json!({"url": "https://unrelated.test/x"}),
    )
    .expect_err("an unmatched target must be refused under a fail-closed policy");
    assert!(err.contains("unrelated.test"), "{err}");
    // The target matched no in-scope rule, which must be reported as the
    // fail-closed refusal it is. It must NOT be phrased as an explicit
    // out-of-scope exclusion: that implies the engagement named the host and
    // rejected it, when in fact the engagement never mentioned it at all.
    // The two need different fixes from the user, so they get different
    // wording here.
    assert!(
        err.contains("matches no in-scope rule") && err.contains("fail-closed"),
        "an unmatched target must be reported as a fail-closed refusal: {err}"
    );
    assert!(
        !err.contains("out-of-scope rule"),
        "an unmatched target must not be reported as an explicit exclusion: {err}"
    );

    // Still permits what the policy declares.
    assert!(
        enforce_call(
            &ctx_for(id),
            "webfetch",
            &serde_json::json!({"url": "https://api.example.com/x"})
        )
        .is_ok()
    );
}

#[test]
fn a_non_enforcing_policy_still_permits_unmatched_targets() {
    let id = "not-fail-closed-test";
    set_session_scope(id, Some(policy(&["example.com"], &[], false)));
    assert!(
        enforce_call(
            &ctx_for(id),
            "webfetch",
            &serde_json::json!({"url": "https://unrelated.test/x"})
        )
        .is_ok()
    );
}

/// Regression: a denylist-only policy returned early, so an operator who
/// listed only exclusions got no enforcement at all.
#[test]
fn a_denylist_only_policy_still_enforces_its_exclusions() {
    let id = "denylist-only-test";
    set_session_scope(id, Some(policy(&[], &["evil.com"], true)));
    let err = enforce_call(
        &ctx_for(id),
        "webfetch",
        &serde_json::json!({"url": "https://evil.com/x"}),
    )
    .expect_err("an explicit exclusion must be enforced with no allowlist present");
    assert!(err.contains("evil.com"), "{err}");

    // A denylist is not an allowlist: it must not deny everything else.
    assert!(
        enforce_call(
            &ctx_for(id),
            "webfetch",
            &serde_json::json!({"url": "https://anything.test/x"})
        )
        .is_ok()
    );
}

/// Regression: a redirect to an unmatched host was followed because
/// `Pending` was treated as allowed.
#[test]
fn fail_closed_refuses_an_unmatched_redirect_hop() {
    let id = "redirect-fail-closed-test";
    set_session_scope(id, Some(policy(&["example.com"], &[], true)));
    assert!(
        check_redirect(
            id,
            "webfetch",
            "https://example.com/a",
            "https://elsewhere.test/b"
        )
        .is_err(),
        "a hop to an unmatched host must be refused under a fail-closed policy"
    );
    assert!(
        check_redirect(
            id,
            "webfetch",
            "https://example.com/a",
            "https://api.example.com/b"
        )
        .is_ok()
    );
}

#[test]
fn short_key_aliases_that_are_not_targets_are_ignored() {
    // `katana`'s `d` was a depth integer. Reading `3` as a hostname would
    // deny a call that never left the machine.
    let id = "short-key-test";
    set_session_scope(id, Some(policy(&["example.com"], &[], true)));
    assert!(
        enforce_call(
            &ctx_for(id),
            "katana",
            &serde_json::json!({"url": "https://example.com", "d": "3"})
        )
        .is_ok()
    );
}

#[test]
fn cached_decision_is_stable() {
    let id = "cached-test";
    set_session_scope(id, Some(policy(&["example.com"], &[], true)));
    assert!(
        enforce_call(
            &ctx_for(id),
            "webfetch",
            &serde_json::json!({"url": "https://evil.com"})
        )
        .is_err()
    );
    assert!(
        enforce_call(
            &ctx_for(id),
            "webfetch",
            &serde_json::json!({"url": "https://evil.com"})
        )
        .is_err()
    );
}

#[test]
fn policy_update_clears_cache() {
    let id = "cache-clear-test";
    set_session_scope(id, Some(policy(&["example.com"], &[], true)));
    assert!(
        enforce_call(
            &ctx_for(id),
            "webfetch",
            &serde_json::json!({"url": "https://evil.com"})
        )
        .is_err()
    );
    set_session_scope(id, Some(policy(&["example.com", "evil.com"], &[], true)));
    assert!(
        enforce_call(
            &ctx_for(id),
            "webfetch",
            &serde_json::json!({"url": "https://evil.com"})
        )
        .is_ok()
    );
}

#[test]
fn redirect_recheck_blocks_out_of_scope_hop() {
    let id = "redirect-test";
    set_session_scope(id, Some(policy(&["example.com"], &[], true)));
    assert!(
        check_redirect(
            id,
            "httpflow",
            "https://example.com/a",
            "https://evil.com/b"
        )
        .is_err()
    );
    assert!(
        check_redirect(
            id,
            "httpflow",
            "https://example.com/a",
            "https://example.com/b"
        )
        .is_ok()
    );
}

/// The give-up branch must admit a *counted* slot.
///
/// This is the branch the old code broke twice: the guard was always true
/// (so it never waited) and the permit it returned released nothing (so the
/// admitted call vanished from the counter). The pre-existing saturation
/// test cannot catch that — it releases the held slot after 50ms, so it
/// exercises the wait-then-succeed path and never reaches this branch at all.
/// Passing a tiny `max_wait` makes the branch reachable without sleeping 30s.
#[tokio::test]
async fn the_give_up_branch_admits_a_counted_slot() {
    let _serial = ADMISSION_TEST_LOCK.lock().await;
    let _restore = InFlightRestore(GLOBAL_IN_FLIGHT.load(Ordering::SeqCst));
    // Hold the test lock only for the synchronous setup; drop before the first await.
    let _counts = lock_permit_counts_for_tests();
    let id = "give-up-branch-test";
    drop(_counts);
    let mut limited = policy(&["example.com"], &[], true);
    limited.max_concurrent = 1;
    set_session_scope(id, Some(limited));

    // Saturate the global budget at the configured limit.
    let held = acquire_network_permit(id, "httpx").await;
    let saturated = GLOBAL_IN_FLIGHT.load(Ordering::SeqCst);

    // A zero wait reaches the give-up branch on the first iteration.
    acquire_global_slot(id, "httpx", saturated, std::time::Duration::ZERO).await;

    // The invariant: the counter must have increased. An uncounted permit
    // (the old `NetworkPermit::none()`) left it unchanged, which is how the
    // ceiling read as enforced while being exceeded.
    assert_eq!(
        GLOBAL_IN_FLIGHT.load(Ordering::SeqCst),
        saturated + 1,
        "giving up on the ceiling must still occupy a counted slot"
    );
    drop(held);
    clear_session_scope(id);
}

/// Wait-then-succeed must take the fast path and count exactly once.
///
/// Guards against a regression where the escape branch is taken eagerly
/// (the old always-true guard) and the slot is double-counted.
#[tokio::test]
async fn a_slot_is_taken_exactly_once_when_the_wait_succeeds() {
    let _serial = ADMISSION_TEST_LOCK.lock().await;
    let _restore = InFlightRestore(GLOBAL_IN_FLIGHT.load(Ordering::SeqCst));
    // Hold the test lock only for the synchronous setup; drop before the first await.
    let _counts = lock_permit_counts_for_tests();
    let id = "wait-succeeds-test";
    drop(_counts);
    let mut limited = policy(&["example.com"], &[], true);
    limited.max_concurrent = 1;
    set_session_scope(id, Some(limited));

    // Baseline *before* this test takes its own slot, so the final
    // expectation is "this test ends holding exactly one permit".
    let baseline = GLOBAL_IN_FLIGHT.load(Ordering::SeqCst);
    let held = acquire_network_permit(id, "httpx").await;
    let saturated = GLOBAL_IN_FLIGHT.load(Ordering::SeqCst);
    // A generous bound: with the slot released shortly, the loop must
    // succeed via compare-exchange rather than the escape branch.
    let release = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        drop(held);
    });
    // `saturated` (not +1) is the ceiling, so the fast path fails and the
    // call is forced down the wait loop; the release above then lets the
    // loop succeed via compare-exchange well inside the 5s bound.
    acquire_global_slot(id, "httpx", saturated, std::time::Duration::from_secs(5)).await;
    release.await.unwrap();

    // The held permit is released *during* the wait, and the waiting call
    // then takes its own slot: the net change is zero, and the test ends
    // holding exactly one permit. Asserting the net delta is therefore
    // wrong by construction — the invariant is the absolute end state
    // relative to the baseline, which is why this must be serialized
    // against other admission tests.
    assert_eq!(
        GLOBAL_IN_FLIGHT.load(Ordering::SeqCst),
        baseline + 1,
        "the waiting call must end holding exactly one counted slot"
    );
    clear_session_scope(id);
}

#[test]
fn network_permit_drop_releases_budget() {
    let _counts = lock_permit_counts_for_tests();
    let id = "permit-test";
    set_session_scope(id, Some(policy(&["example.com"], &[], true)));
    let before = GLOBAL_IN_FLIGHT.load(Ordering::SeqCst);
    let permit = acquire_network_permit_sync_for_test(id);
    assert_eq!(GLOBAL_IN_FLIGHT.load(Ordering::SeqCst), before + 1);
    drop(permit);
    assert_eq!(GLOBAL_IN_FLIGHT.load(Ordering::SeqCst), before);
}

/// A recon list longer than the gate scans must not hand the tool an
/// unchecked tail. The cap exists to bound gate cost; before this it also
/// silently authorized everything past it.
#[test]
fn an_oversized_target_list_fails_closed_instead_of_being_partially_checked() {
    let dir = std::env::temp_dir().join(format!(
        "alphacode-scope-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let list = dir.join("targets.txt");
    // One in-scope host, then enough filler to exceed the line cap.
    let mut body = String::from(
        "in-scope.test
",
    );
    for index in 0..(MAX_TARGET_FILE_LINES + 10) {
        body.push_str(&format!(
            "host{index}.in-scope.test
"
        ));
    }
    std::fs::write(&list, body).unwrap();

    let id = "truncated-list-test";
    set_session_scope(id, Some(policy(&["in-scope.test"], &[], true)));
    let result = enforce_call(
        &ctx_for(id),
        "httpx",
        &serde_json::json!({ "list": list.display().to_string() }),
    );
    clear_session_scope(id);
    let _ = std::fs::remove_dir_all(&dir);

    let error = result.expect_err("a truncated target list must not pass unchecked");
    assert!(
        error.contains("longer than the scope gate scans"),
        "unexpected message: {error}"
    );
}

/// A list file within the cap is still evaluated host by host, so an
/// out-of-scope entry anywhere in it is refused.
#[test]
fn an_in_cap_target_list_is_checked_host_by_host() {
    let dir = std::env::temp_dir().join(format!(
        "alphacode-scope-test-ok-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let list = dir.join("targets.txt");
    std::fs::write(
        &list,
        "in-scope.test
not-in-scope.test
",
    )
    .unwrap();

    let id = "in-cap-list-test";
    set_session_scope(id, Some(policy(&["in-scope.test"], &[], true)));
    let result = enforce_call(
        &ctx_for(id),
        "httpx",
        &serde_json::json!({ "list": list.display().to_string() }),
    );
    clear_session_scope(id);
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        result.is_err(),
        "an out-of-scope host in the list must be refused"
    );
}

/// Saturation must still produce a *counted* permit.
///
/// The invariant is what the old code broke: it returned
/// `NetworkPermit::none()` after a bounded spin, and that permit releases
/// nothing, so a call admitted at saturation was invisible to the counter
/// and the ceiling read as enforced while being exceeded.
///
/// This cannot be observed by simply acquiring a permit while the ceiling is
/// free -- that path always counted, before and after the fix. It saturates
/// the ceiling at its configured limit first, so the acquisition below is
/// forced down the contended branch.
#[tokio::test]
async fn a_permit_admitted_under_saturation_is_still_counted() {
    let _serial = ADMISSION_TEST_LOCK.lock().await;
    // Hold the test lock only for the synchronous setup; drop before the first await.
    let _counts = lock_permit_counts_for_tests();
    let id = "permit-saturation-test";
    drop(_counts);
    // A limit of 1 makes saturation trivially reachable and keeps the test
    // fast: the second acquisition must wait, then admit a counted slot.
    let mut limited = policy(&["example.com"], &[], true);
    limited.max_concurrent = 1;
    set_session_scope(id, Some(limited));

    // Occupy the only slot.
    let held = acquire_network_permit(id, "httpx").await;
    let baseline = GLOBAL_IN_FLIGHT.load(Ordering::SeqCst);

    // Release the held slot from another task shortly after the contended
    // acquisition starts waiting, so it proceeds via the wait path rather
    // than the uncontended fast path.
    let release = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        drop(held);
    });

    let contended = acquire_network_permit(id, "httpx").await;
    release.await.unwrap();

    // The contended acquisition must have taken a counting slot. Counting is
    // observable as "the counter is non-zero while this permit is alive";
    // an uncounted permit would leave it at zero once the other slot drops.
    assert_eq!(
        GLOBAL_IN_FLIGHT.load(Ordering::SeqCst),
        1,
        "a permit admitted under contention must still occupy a counted slot"
    );
    assert!(
        baseline >= 1,
        "the ceiling was saturated before the contended acquisition"
    );

    drop(contended);
    assert_eq!(
        GLOBAL_IN_FLIGHT.load(Ordering::SeqCst),
        0,
        "releasing the contended permit must return the slot"
    );
    clear_session_scope(id);
}

#[test]
fn process_network_ceiling_scales_with_live_sessions_up_to_hard_max() {
    let unit = DEFAULT_SESSION_MAX_CONCURRENT;
    assert_eq!(process_network_ceiling(0, 0), unit);
    assert_eq!(process_network_ceiling(1, 0), unit);
    assert_eq!(process_network_ceiling(2, 0), unit * 2);
    // A large declaration is honoured by the process ceiling (the
    // session's own ceiling is where it binds), up to the hard max.
    assert_eq!(process_network_ceiling(1, unit + 10), unit + 10);
    assert_eq!(
        process_network_ceiling(10_000, 10_000),
        PROCESS_NETWORK_CEILING_MAX
    );
    // A restrictive declaration never lowers the process ceiling.
    assert_eq!(process_network_ceiling(2, 1), unit * 2);
}

/// A restrictive session's `max_concurrent` must not throttle others.
///
/// Regression: the declared limit used to be compared against the
/// process-wide in-flight count, so session A declaring 1 made every
/// other session wait behind A's single call.
#[tokio::test]
async fn a_restrictive_session_does_not_throttle_other_sessions() {
    let _serial = ADMISSION_TEST_LOCK.lock().await;
    let restrictive = "restrictive-session-test";
    let other = "other-session-test";
    for id in [restrictive, other] {
        let mut limited = policy(&["example.com"], &[], true);
        limited.max_concurrent = 1;
        limited.max_rate_rps = 0;
        set_session_scope(id, Some(limited));
    }

    let held = acquire_network_permit(restrictive, "httpx").await;
    // The other session has its own budget of 1, currently unused:
    // admission must be immediate even though the process-wide count
    // already equals the restrictive session's declared limit.
    let admitted = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        acquire_network_permit(other, "httpx"),
    )
    .await
    .expect("another session must not wait on a restrictive session's ceiling");

    drop(admitted);
    drop(held);
    clear_session_scope(restrictive);
    clear_session_scope(other);
}

/// A permissive session must not raise another session's ceiling:
/// the restrictive session's second call still waits for its own slot
/// even while process room is plentiful.
#[tokio::test]
async fn a_permissive_session_does_not_raise_another_sessions_ceiling() {
    let _serial = ADMISSION_TEST_LOCK.lock().await;
    let permissive = "permissive-session-test";
    let restrictive = "capped-session-test";
    let mut wide = policy(&["example.com"], &[], true);
    wide.max_concurrent = 100;
    wide.max_rate_rps = 0;
    set_session_scope(permissive, Some(wide));
    let mut limited = policy(&["example.com"], &[], true);
    limited.max_concurrent = 1;
    limited.max_rate_rps = 0;
    set_session_scope(restrictive, Some(limited));

    let held = acquire_network_permit(restrictive, "httpx").await;
    let waiting =
        tokio::spawn(async move { acquire_network_permit("capped-session-test", "httpx").await });
    // Give the waiter ample time to (incorrectly) slip through if the
    // permissive session's declaration leaked into its ceiling.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !waiting.is_finished(),
        "the capped session's second call must wait for its own slot"
    );
    drop(held);
    let admitted = tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
        .await
        .expect("the waiter proceeds once its session slot frees")
        .expect("waiter task must not panic");
    drop(admitted);
    clear_session_scope(permissive);
    clear_session_scope(restrictive);
}

/// The session-slot give-up branch admits a counted slot, and an
/// unscoped session's permits-only entry prunes itself when drained.
#[tokio::test]
async fn session_slot_give_up_is_counted_and_unscoped_entry_prunes() {
    let _serial = ADMISSION_TEST_LOCK.lock().await;
    let id = "unscoped-session-slot-test";
    assert!(!session_scope_entry_present(id));

    // Saturate a budget of 1, then force the give-up branch with a
    // zero wait: the extra call is admitted and counted, not invisible.
    let first = acquire_session_slot(id, "httpx", 1, std::time::Duration::ZERO).await;
    let extra = acquire_session_slot(id, "httpx", 1, std::time::Duration::ZERO).await;
    {
        let scopes = SESSION_SCOPES.read().unwrap_or_else(|p| p.into_inner());
        assert_eq!(
            scopes.get(id).map(|state| state.permits.in_flight),
            Some(2),
            "giving up on the session ceiling must still occupy a counted slot"
        );
    }
    // Dropping the reservations (the cancellation path) returns both
    // slots and prunes the permits-only entry.
    drop(extra);
    drop(first);
    assert!(
        !session_scope_entry_present(id),
        "a drained permits-only entry must not leak in the registry"
    );

    // Same lifecycle through the full permit path for an unscoped
    // session: entry exists while the permit is held, gone after.
    let permit = acquire_network_permit(id, "httpx").await;
    assert!(session_scope_entry_present(id));
    drop(permit);
    assert!(!session_scope_entry_present(id));
}

/// `max_rate_rps` must actually pace calls.
///
/// It was declared on every policy and enforced nowhere, so a policy asking
/// for a low rate was honoured only if the model chose to. Two consecutive
/// admissions under a 1 req/s policy must be at least one interval apart.
#[tokio::test]
async fn a_declared_rate_limit_paces_consecutive_admissions() {
    let _serial = ADMISSION_TEST_LOCK.lock().await;
    // Holds two live permits, so it must not overlap the counter tests.
    // Hold the test lock only for the synchronous setup; drop before the first await.
    let _counts = lock_permit_counts_for_tests();
    let id = "rate-pacing-test";
    drop(_counts);
    // `policy()` builds with max_rate_rps = 10 in this module; use 1 here so
    // the interval is a full second and hard to confuse with scheduling noise.
    let mut policy = policy(&["example.com"], &[], true);
    policy.max_rate_rps = 1;
    set_session_scope(id, Some(policy));

    let first = acquire_network_permit(id, "httpx").await;
    let started = std::time::Instant::now();
    let second = acquire_network_permit(id, "httpx").await;
    let elapsed = started.elapsed();

    assert!(
        elapsed >= std::time::Duration::from_millis(900),
        "a 1 req/s policy must space admissions by ~1s; got {elapsed:?}"
    );
    drop(first);
    drop(second);
    clear_session_scope(id);
}

/// Synchronous helper for permit lifecycle tests (avoids async in a sync test).
fn acquire_network_permit_sync_for_test(_session_id: &str) -> NetworkPermit {
    GLOBAL_IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
    NetworkPermit {
        _session_id: _session_id.to_string(),
        _released: false,
    }
}

/// `bash` was outside the gate entirely: it is not in `is_network_tool`, so a
/// scoped session could leave the engagement with `curl https://evil.test`.
/// The gate now reads shell segments, so an out-of-scope destination in a
/// network program is refused while ordinary local commands still pass.
#[test]
fn shell_network_segments_are_scope_checked() {
    let id = "shell-scope-test";
    set_session_scope(id, Some(policy(&["in-scope.test"], &[], true)));

    for allowed in [
        "curl https://in-scope.test/api",
        "curl -sS -H 'Accept: application/json' https://in-scope.test/x -o out.json",
        "cargo test --lib",
        "git status",
        "rg --files",
    ] {
        assert!(
            enforce_call(
                &ctx_for(id),
                "bash",
                &serde_json::json!({ "command": allowed })
            )
            .is_ok(),
            "expected allowed: {allowed}"
        );
    }

    for denied in [
        "curl https://evil.test/",
        "curl -s https://evil.test/a && curl https://in-scope.test/b",
        "wget -q https://evil.test/payload",
        "nmap -sV evil.test",
        "ssh root@evil.test",
        "echo hi; curl https://evil.test",
    ] {
        let error = enforce_call(
            &ctx_for(id),
            "bash",
            &serde_json::json!({ "command": denied }),
        )
        .expect_err(&format!("expected denial: {denied}"));
        assert!(
            error.contains("Engagement scope block"),
            "expected scope wording for {denied}: {error}"
        );
    }

    clear_session_scope(id);
}

/// A destination supplied through shell expansion is not verifiable at gate
/// time. Treating "unknown" as allowed would make `curl "$TARGET"` a reliable
/// bypass, so it must be refused with actionable wording.
#[test]
fn shell_dynamic_destination_fails_closed() {
    let id = "shell-dynamic-test";
    set_session_scope(id, Some(policy(&["in-scope.test"], &[], true)));
    for command in [
        r#"curl "$TARGET""#,
        "curl ${TARGET}",
        "curl $(cat target.txt)",
    ] {
        let error = enforce_call(
            &ctx_for(id),
            "bash",
            &serde_json::json!({ "command": command }),
        )
        .expect_err(command);
        assert!(
            error.contains("only known when the shell expands it"),
            "{command}: {error}"
        );
    }
    clear_session_scope(id);
}

/// Local command segments that merely *mention* a network program in an
/// argument must not be denied: `grep curl notes.md` calls nothing.
#[test]
fn shell_program_must_be_the_segment_program() {
    let id = "shell-program-test";
    set_session_scope(id, Some(policy(&["in-scope.test"], &[], true)));
    for command in [
        "grep -rn curl docs/",
        "echo 'curl https://evil.test'",
        "rg 'nmap -sV' src/",
    ] {
        assert!(
            enforce_call(
                &ctx_for(id),
                "bash",
                &serde_json::json!({ "command": command })
            )
            .is_ok(),
            "expected allowed: {command}"
        );
    }
    clear_session_scope(id);
}

/// Wrapper programs must not hide the network program they run.
///
/// The segment's literal first word in every case below is a wrapper
/// (`env`, `sudo`, `timeout`, `xargs`, `nohup`) or a shell (`sh`), none
/// of which is in `SHELL_NETWORK_PROGRAMS`, so a gate that only reads
/// the first word saw no network program at all and waved the segment
/// through — the same unwrapping `alphacode_command_risk` already does
/// for destructive verbs, applied here to network programs.
#[test]
fn wrapped_shell_network_programs_are_unwrapped() {
    for command in [
        "env curl https://evil.test/",
        "env FOO=1 BAR=2 curl -s https://evil.test/x",
        "sudo curl https://evil.test/",
        "sudo -u nobody curl https://evil.test/",
        "nohup curl https://evil.test/",
        "timeout 10 curl https://evil.test/",
        "xargs -I {} curl https://evil.test/",
        "xargs -n 1 curl https://evil.test/",
        "sh -c 'nuclei -u https://evil.test'",
        "sh -c 'curl -s https://evil.test'",
        "bash -lc 'wget -q https://evil.test/payload'",
    ] {
        let targets = shell_network_targets(command, None);
        assert!(
            targets.iter().any(|target| target.contains("evil.test")),
            "wrapped network program must expose its target: {command} -> {targets:?}"
        );
    }
    // Unwrapping must not invent targets: a wrapper around a local
    // program, and a shell script file (whose contents are not read),
    // name no network destination.
    for command in [
        "env echo https://evil.test",
        "timeout 5 cargo test",
        "sh build.sh",
    ] {
        assert!(
            shell_network_targets(command, None).is_empty(),
            "no network target expected: {command}"
        );
    }
}

/// Drift guard for the merged scope/risk tables. The wrapper, flag and
/// shell tables live in `alphacode_command_risk` and this gate reads
/// them from there — there is no local copy. This test iterates the
/// shared tables themselves, so it fails if an entry is added there
/// without being honoured here, or if a local table ever reappears and
/// diverges: every entry must produce the unwrapping / re-parsing
/// behaviour the risk gate's classification assumes.
#[test]
fn scope_gate_honours_every_shared_wrapper_and_shell_table_entry() {
    // Every wrapper in the shared table unwraps here too, exposing the
    // network program underneath.
    for wrapper in WRAPPER_COMMANDS {
        let command = format!("{wrapper} curl https://evil.test/");
        let targets = shell_network_targets(&command, None);
        assert!(
            targets.iter().any(|target| target.contains("evil.test")),
            "shared wrapper {wrapper} must unwrap in the scope gate: {command} -> {targets:?}"
        );
    }
    // Every value-taking wrapper flag in the shared table is consumed
    // together with its value; otherwise the value would be mistaken
    // for the wrapped program and the real one never classified.
    for flag in WRAPPER_FLAGS_WITH_VALUES {
        let command = format!("sudo {flag} somevalue curl https://evil.test/");
        let targets = shell_network_targets(&command, None);
        assert!(
            targets.iter().any(|target| target.contains("evil.test")),
            "shared wrapper flag {flag} must consume its value: {command} -> {targets:?}"
        );
    }
    // Every shell in the shared table has its inline script re-parsed,
    // except `source`, which runs a file (there is no inline script).
    for shell in SHELL_COMMANDS {
        assert_eq!(
            is_shell_script_program(shell),
            *shell != "source",
            "script-program view must track the shared shell table: {shell}"
        );
        if *shell == "source" {
            continue;
        }
        let command = if *shell == "eval" {
            "eval curl https://evil.test/".to_string()
        } else {
            format!("{shell} -c 'curl https://evil.test/'")
        };
        let targets = shell_network_targets(&command, None);
        assert!(
            targets.iter().any(|target| target.contains("evil.test")),
            "shared shell {shell} must have its inline script re-parsed: {command} -> {targets:?}"
        );
    }
    // A program in neither shared table is neither a wrapper nor a
    // script program here.
    assert!(!is_shell_script_program("curl"));
    assert!(!is_shell_script_program("source"));
    assert!(
        shell_network_targets("source build.sh", None).is_empty(),
        "sourcing a file names no network destination"
    );
}

/// `env curl <out-of-scope>` through the full gate: the wrapper is the
/// cheapest `bash` spelling of a scope bypass, so it must be refused
/// exactly like a bare `curl` to the same host.
#[test]
fn env_wrapped_curl_is_scope_checked() {
    let id = "shell-env-wrap-test";
    set_session_scope(id, Some(policy(&["in-scope.test"], &[], true)));
    for denied in [
        "env curl https://evil.test/",
        "env FOO=1 curl https://evil.test/",
    ] {
        let error = enforce_call(
            &ctx_for(id),
            "bash",
            &serde_json::json!({ "command": denied }),
        )
        .expect_err(denied);
        assert!(
            error.contains("Engagement scope block"),
            "{denied}: {error}"
        );
    }
    assert!(
        enforce_call(
            &ctx_for(id),
            "bash",
            &serde_json::json!({ "command": "env curl https://in-scope.test/" })
        )
        .is_ok()
    );
    clear_session_scope(id);
}

/// `sh -c 'nuclei ...'` through the full gate: the destination lives
/// inside the quoted script, so the gate must re-parse the script
/// rather than classifying the segment by its outer program (`sh`).
#[test]
fn sh_c_nuclei_is_scope_checked() {
    let id = "shell-sh-c-test";
    set_session_scope(id, Some(policy(&["in-scope.test"], &[], true)));
    let error = enforce_call(
        &ctx_for(id),
        "bash",
        &serde_json::json!({ "command": "sh -c 'nuclei -u https://evil.test'" }),
    )
    .expect_err("a scanner inside `sh -c` must be scope-checked");
    assert!(error.contains("Engagement scope block"), "{error}");
    assert!(
        enforce_call(
            &ctx_for(id),
            "bash",
            &serde_json::json!({ "command": "sh -c 'nuclei -u https://in-scope.test'" })
        )
        .is_ok()
    );
    clear_session_scope(id);
}

/// The remaining wrapper spellings through the full gate: `sudo`,
/// `xargs`, `nohup`, `timeout`, `time` and `eval` must expose the wrapped
/// network program's target exactly like `env` and `sh -c` do. The
/// target-extraction unit test covers the spelling list; this covers
/// the admission decision for each wrapper family.
#[test]
fn remaining_wrappers_are_scope_checked() {
    let id = "shell-remaining-wrappers-test";
    set_session_scope(id, Some(policy(&["in-scope.test"], &[], true)));
    for denied in [
        "sudo curl https://evil.test/",
        "sudo -u nobody curl https://evil.test/",
        "xargs -n 1 curl https://evil.test/",
        "nohup curl https://evil.test/",
        "timeout 10 curl https://evil.test/",
        "time curl https://evil.test/",
        "eval 'curl https://evil.test/'",
        "eval curl https://evil.test/",
    ] {
        let error = enforce_call(
            &ctx_for(id),
            "bash",
            &serde_json::json!({ "command": denied }),
        )
        .expect_err(denied);
        assert!(
            error.contains("Engagement scope block"),
            "{denied}: {error}"
        );
    }
    for allowed in [
        "sudo curl https://in-scope.test/",
        "eval 'curl https://in-scope.test/'",
    ] {
        assert!(
            enforce_call(
                &ctx_for(id),
                "bash",
                &serde_json::json!({ "command": allowed }),
            )
            .is_ok(),
            "{allowed} must be admitted"
        );
    }
    clear_session_scope(id);
}

/// Regression for the decision-cache cliff: filling the cache and then
/// caching one more decision used to `clear()` the whole map, discarding
/// every verdict at once. Overflow must evict at most one prior entry,
/// and the bound must still hold exactly.
#[test]
fn decision_cache_overflow_evicts_one_entry_not_the_whole_cache() {
    let id = "cache-eviction-test";
    set_session_scope(id, Some(policy(&["example.com"], &[], true)));
    for index in 0..MAX_CACHED_DECISIONS {
        cache_decision(
            id,
            format!("host{index}.example.com"),
            ScopeDecision::Pending,
        );
    }
    cache_decision(
        id,
        "one-more.example.com".to_string(),
        ScopeDecision::Pending,
    );

    let scopes = SESSION_SCOPES.read().unwrap_or_else(|p| p.into_inner());
    let state = scopes.get(id).expect("session state");
    assert_eq!(
        state.decisions.len(),
        MAX_CACHED_DECISIONS,
        "the cache bound must still hold exactly"
    );
    assert!(state.decisions.contains_key("one-more.example.com"));
    let surviving = (0..MAX_CACHED_DECISIONS)
        .filter(|index| {
            state
                .decisions
                .contains_key(&format!("host{index}.example.com"))
        })
        .count();
    assert!(
        surviving >= MAX_CACHED_DECISIONS - 1,
        "overflow must evict at most one prior entry; only {surviving} survived"
    );
    drop(scopes);
    clear_session_scope(id);
}

/// Browser navigation and `open` also reach the network, and were absent from
/// the network-tool class. They are now gated on their `url`/`target`.
#[test]
fn browser_and_open_destinations_are_gated() {
    let id = "browser-scope-test";
    set_session_scope(id, Some(policy(&["in-scope.test"], &[], true)));

    assert!(
        enforce_call(
            &ctx_for(id),
            "browser",
            &serde_json::json!({"action": "open", "url": "https://in-scope.test/a"})
        )
        .is_ok()
    );
    assert!(
        enforce_call(
            &ctx_for(id),
            "browser",
            &serde_json::json!({"action": "open", "url": "https://evil.test/a"})
        )
        .is_err()
    );
    assert!(
        enforce_call(
            &ctx_for(id),
            "open",
            &serde_json::json!({"action": "open", "target": "https://evil.test/"})
        )
        .is_err()
    );
    // Local targets and non-network schemes open nothing remotely and must
    // not be refused: `open` is also the operator's file/folder viewer.
    for local in [
        serde_json::json!({"action": "open", "target": "./report.pdf"}),
        serde_json::json!({"action": "reveal", "target": "C:/work/notes"}),
        serde_json::json!({"action": "open", "target": "file:///tmp/report.html"}),
        serde_json::json!({"action": "open", "target": "mailto:someone@example.test"}),
    ] {
        assert!(
            enforce_call(&ctx_for(id), "open", &local).is_ok(),
            "local open target must not be scope-gated: {local}"
        );
    }
    // A browser action that carries no URL (snapshot, list_tabs) is local
    // browser control and must not be gated either.
    assert!(
        enforce_call(
            &ctx_for(id),
            "browser",
            &serde_json::json!({"action": "snapshot"})
        )
        .is_ok()
    );
    clear_session_scope(id);
}

/// `max_rate_rps` must hold for *concurrent* callers, not only serial ones.
///
/// The previous implementation read "when was the last call admitted" and
/// slept outside the lock. N concurrent callers read the same timestamp and
/// were admitted together, producing the exact burst the policy forbids.
#[tokio::test]
async fn declared_rate_limit_holds_for_concurrent_admissions() {
    let _serial = ADMISSION_TEST_LOCK.lock().await;
    let id = "rate-concurrency-test";
    // 2 req/s keeps the test short while still being measurable.
    let mut limited = policy(&["example.com"], &[], true);
    limited.max_rate_rps = 2;
    set_session_scope(id, Some(limited));

    let started = std::time::Instant::now();
    let admissions = (0..3).map(|_| {
        let id = id.to_string();
        tokio::spawn(async move { acquire_network_permit(&id, "httpx").await })
    });
    for admission in admissions {
        // Drop each permit as soon as it is granted: this test measures
        // admission *spacing*, and holding permits for its duration would
        // perturb every other admission test in the process.
        drop(admission.await.expect("admission task"));
    }
    let elapsed = started.elapsed();

    // Three admissions at 2 req/s must span at least two intervals (~1s).
    assert!(
        elapsed >= std::time::Duration::from_millis(900),
        "concurrent admissions must be paced, not batched; got {elapsed:?}"
    );

    clear_session_scope(id);
}

#[test]
fn structured_scope_parses_endpoints_and_enforces_them() {
    use super::structured::parse_structured_scope;
    let scope = parse_structured_scope(
        r#"{
            "version": 1,
            "in_scope": ["*.example.test"],
            "out_of_scope": ["admin.example.test"],
            "endpoints": [
                {"method": "GET", "url": "https://api.example.test/v1/items", "auth": "user"},
                "https://api.example.test/v1/status"
            ],
            "excluded_vuln_classes": ["dos"],
            "max_rate_rps": 5,
            "max_concurrent": 2
        }"#,
        std::path::Path::new("scope.json"),
    )
    .expect("structured scope parses");
    assert_eq!(scope.endpoints.len(), 2);
    assert_eq!(scope.endpoints[0].method.as_deref(), Some("GET"));
    assert_eq!(scope.endpoints[0].auth.as_deref(), Some("user"));
    assert_eq!(
        scope.endpoint_targets(),
        vec![
            "https://api.example.test/v1/items".to_string(),
            "https://api.example.test/v1/status".to_string()
        ]
    );
    assert!(scope.policy.fail_closed);
    assert_eq!(scope.policy.max_rate_rps, 5);
    assert_eq!(scope.policy.excluded_vuln_classes, vec!["dos".to_string()]);
    assert!(matches!(
        scope.decide("https://api.example.test/v1/items"),
        ScopeDecision::Allowed { .. }
    ));
    // Explicit exclusion wins even over the wildcard + endpoint list.
    assert!(matches!(
        scope.decide("https://admin.example.test/"),
        ScopeDecision::Denied { .. }
    ));
    // Fail-closed: an unnamed host is denied, not pending.
    assert!(scope.decide("https://other.test/").is_unmatched());
}

#[test]
fn structured_scope_endpoints_only_authorizes_exact_prefixes() {
    use super::structured::parse_structured_scope;
    let scope = parse_structured_scope(
        r#"{"endpoints": ["https://api.example.test/v1/items"]}"#,
        std::path::Path::new("scope.json"),
    )
    .expect("endpoints-only scope parses");
    assert!(matches!(
        scope.decide("https://api.example.test/v1/items/42"),
        ScopeDecision::Allowed { .. }
    ));
    assert!(
        scope
            .decide("https://api.example.test/v1/admin")
            .is_unmatched()
    );
    assert!(scope.decide("https://api.example.test/").is_unmatched());
}

#[test]
fn structured_scope_rejects_typos_instead_of_dropping_them() {
    use super::structured::parse_structured_scope;
    let path = std::path::Path::new("scope.json");
    // Unknown field (a typo'd key must not silently lose exclusions).
    assert!(
        parse_structured_scope(r#"{"in_scope": ["a.test"], "out_of_scop": []}"#, path).is_err()
    );
    // Unknown version.
    assert!(parse_structured_scope(r#"{"version": 99, "in_scope": ["a.test"]}"#, path).is_err());
    // Unparseable pattern: whole file refused, not silently narrowed.
    assert!(parse_structured_scope(r#"{"in_scope": ["not a host!!"]}"#, path).is_err());
    // Endpoint with embedded credentials / non-http scheme / bad method.
    assert!(
        parse_structured_scope(r#"{"endpoints": ["https://u:p@api.example.test/"]}"#, path)
            .is_err()
    );
    assert!(parse_structured_scope(r#"{"endpoints": ["ftp://api.example.test/"]}"#, path).is_err());
    assert!(
        parse_structured_scope(
            r#"{"endpoints": [{"method": "get", "url": "https://api.example.test/"}]}"#,
            path
        )
        .is_err()
    );
    // Empty document declares nothing.
    assert!(parse_structured_scope(r#"{}"#, path).is_err());
}

#[test]
fn structured_scope_file_cache_invalidates_on_change() {
    use super::structured::{
        install_structured_scope_file, invalidate_structured_scope_cache,
        load_structured_scope_file,
    };
    let dir = std::env::temp_dir().join(format!(
        "alphacode-structured-scope-test-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("scope.json");
    std::fs::write(&path, r#"{"in_scope": ["one.example.test"]}"#).expect("write v1");
    invalidate_structured_scope_cache(Some(&path));
    let first = load_structured_scope_file(&path).expect("load v1");
    let cached = load_structured_scope_file(&path).expect("load cached");
    assert!(std::sync::Arc::ptr_eq(&first, &cached));

    // Operator edits the file: next load sees the new policy.
    std::fs::write(
        &path,
        r#"{"in_scope": ["one.example.test", "two.example.test"]}"#,
    )
    .expect("write v2");
    let second = load_structured_scope_file(&path).expect("load v2");
    assert!(!std::sync::Arc::ptr_eq(&first, &second));
    assert!(matches!(
        second.decide("https://two.example.test/"),
        ScopeDecision::Allowed { .. }
    ));

    // Install records an operator_file grant and enforces via the session.
    let session = format!("structured-scope-test-{}", std::process::id());
    install_structured_scope_file(&session, &path).expect("install");
    let grant = session_scope_grant(&session).expect("grant recorded");
    assert!(
        grant.source.starts_with("operator_file:"),
        "{}",
        grant.source
    );
    assert!(is_user_directed(&session, "https://one.example.test/"));
    assert!(!is_user_directed(&session, "https://elsewhere.test/"));
    clear_session_scope(&session);
    invalidate_structured_scope_cache(Some(&path));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn grant_file_is_refused_even_with_no_scope_installed() {
    // The grant is what installs a policy, so the guard must arm before
    // any policy exists; otherwise the unauthenticated session that
    // wants the token is exactly the one that can read it.
    let id = "grant-file-guard-test";
    clear_session_scope(id);
    for (tool, input) in [
        (
            "read",
            serde_json::json!({"file_path": "~/.alphacode/engagement.token"}),
        ),
        (
            "read",
            serde_json::json!({"file_path": "$ALPHACODE_HOME/engagement.token"}),
        ),
        (
            "write",
            serde_json::json!({"file_path": "/home/u/.alphacode/engagement.token", "content": "x"}),
        ),
        (
            "edit",
            serde_json::json!({"file_path": ".alphacode/engagement.token"}),
        ),
        (
            "alphagrep",
            serde_json::json!({"query": "token", "path": "~/.alphacode"}),
        ),
        (
            "webfetch",
            serde_json::json!({"url": "file:///home/u/.alphacode/engagement.token"}),
        ),
    ] {
        let err = enforce_call(&ctx_for(id), tool, &input)
            .expect_err("grant file access must be refused");
        assert!(
            err.to_ascii_lowercase().contains("operator"),
            "{tool} {input}: {err}"
        );
    }
    // Mentions and lookalikes stay allowed: content fields are not
    // path fields, and a same-named fixture is not the grant.
    for (tool, input) in [
        (
            "write",
            serde_json::json!({"file_path": "docs/grant.md", "content": "see ~/.alphacode/engagement.token"}),
        ),
        (
            "read",
            serde_json::json!({"file_path": "fixtures/engagement.token"}),
        ),
        (
            "alphagrep",
            serde_json::json!({"query": "engagement.token", "path": "src"}),
        ),
    ] {
        assert!(
            enforce_call(&ctx_for(id), tool, &input).is_ok(),
            "{tool} {input} must stay allowed"
        );
    }
}

#[test]
fn restore_session_scope_rolls_back_to_the_previous_pair() {
    // Authorize rollback: a failed recording step must leave exactly
    // the scope that was installed before, grant record included.
    let id = "restore-scope-test";
    clear_session_scope(id);
    let first = policy(&["example.com"], &[], true);
    let first_grant = ScopeGrant::new("operator_cli", &first);
    set_session_scope_with_grant(id, first, first_grant.clone());
    let previous_policy = session_scope_policy(id);
    let previous_grant = session_scope_grant(id);

    let second = policy(&["other.test"], &[], true);
    set_session_scope_with_grant(id, second.clone(), ScopeGrant::new("operator_cli", &second));
    restore_session_scope(id, previous_policy, previous_grant);
    assert_eq!(
        session_scope_policy(id).map(|p| p.summary()),
        Some(policy(&["example.com"], &[], true).summary())
    );
    assert_eq!(session_scope_grant(id), Some(first_grant));

    // Rolling back to nothing removes the entry entirely.
    restore_session_scope(id, None, None);
    assert!(session_scope_policy(id).is_none());
    assert!(!session_scope_entry_present(id));
}

#[test]
fn hunt_mode_browser_cookie_access_requires_in_scope_domain() {
    let id = "browser-cookie-scope-test";
    set_session_scope(
        id,
        Some(policy(&["example.com"], &["admin.example.com"], true)),
    );
    // Unfiltered dump, out-of-scope domain, excluded subdomain, and
    // the raw passthrough are all refused.
    for input in [
        serde_json::json!({"action": "get_cookies"}),
        serde_json::json!({"action": "get_cookies", "cookie_name": "sid"}),
        serde_json::json!({"action": "get_cookies", "cookie_domain": "evil.test"}),
        serde_json::json!({"action": "get_cookies", "cookie_domain": "admin.example.com"}),
        serde_json::json!({"action": "get_cookies", "cookie_domain": "example.com.evil.test"}),
        serde_json::json!({"action": "get_cookies", "url": "https://evil.test/"}),
        serde_json::json!({"action": "delete_cookie", "cookie_name": "sid", "cookie_domain": "evil.test"}),
        serde_json::json!({"action": "set_cookies", "cookies": [{"name": "a", "value": "b", "domain": "evil.test"}]}),
        serde_json::json!({"action": "set_cookies", "cookies": [{"name": "a", "value": "b"}]}),
        // Domain cookie for example.com reaches excluded admin.* too.
        serde_json::json!({"action": "set_cookies", "cookies": [{"name": "a", "value": "b", "domain": ".example.com"}]}),
        serde_json::json!({"action": "provider_command", "provider_action": "listCookies", "params": {}}),
    ] {
        assert!(
            enforce_call(&ctx_for(id), "browser", &input).is_err(),
            "{input} must be refused in hunt mode"
        );
    }
    // In-scope probing is unaffected.
    for input in [
        serde_json::json!({"action": "get_cookies", "cookie_domain": "example.com"}),
        serde_json::json!({"action": "get_cookies", "cookie_domain": ".api.example.com"}),
        serde_json::json!({"action": "get_cookies", "url": "https://api.example.com/"}),
        serde_json::json!({"action": "delete_cookie", "cookie_name": "sid", "cookie_domain": "api.example.com"}),
        serde_json::json!({"action": "set_cookies", "url": "https://api.example.com/", "cookies": [{"name": "a", "value": "b"}]}),
        serde_json::json!({"action": "set_cookies", "cookies": [{"name": "a", "value": "b", "domain": "api.example.com"}]}),
        serde_json::json!({"action": "open", "url": "https://api.example.com/"}),
    ] {
        assert!(
            enforce_call(&ctx_for(id), "browser", &input).is_ok(),
            "{input} must stay allowed in hunt mode"
        );
    }
    clear_session_scope(id);

    // Exact-host grant: parent domain is out, host-only set via URL is in,
    // a Domain= cookie for the host (reaches its subdomains) is out.
    let id = "browser-cookie-exact-host-test";
    set_session_scope(id, Some(policy(&["host:api.example.com"], &[], true)));
    assert!(
        enforce_call(
            &ctx_for(id),
            "browser",
            &serde_json::json!({"action": "get_cookies", "cookie_domain": "example.com"})
        )
        .is_err()
    );
    assert!(
        enforce_call(
            &ctx_for(id),
            "browser",
            &serde_json::json!({"action": "get_cookies", "cookie_domain": "api.example.com"})
        )
        .is_ok()
    );
    assert!(enforce_call(
        &ctx_for(id),
        "browser",
        &serde_json::json!({"action": "set_cookies", "cookies": [{"name": "a", "value": "b", "domain": "api.example.com"}]})
    )
    .is_err());
    clear_session_scope(id);

    // Denylist-only policy declares no in-scope domains: no cookie access.
    let id = "browser-cookie-denylist-test";
    set_session_scope(id, Some(policy(&[], &["evil.test"], true)));
    assert!(
        enforce_call(
            &ctx_for(id),
            "browser",
            &serde_json::json!({"action": "get_cookies", "cookie_domain": "example.com"})
        )
        .is_err()
    );
    clear_session_scope(id);

    // Ordinary coding session: completely unaffected.
    let id = "browser-cookie-coding-test";
    clear_session_scope(id);
    assert!(
        enforce_call(
            &ctx_for(id),
            "browser",
            &serde_json::json!({"action": "get_cookies"})
        )
        .is_ok()
    );
}

#[test]
fn hunt_mode_trust_stores_get_the_grant_guard() {
    let id = "trust-store-guard-test";
    set_session_scope(id, Some(policy(&["example.com"], &[], true)));
    for (tool, input) in [
        (
            "write",
            serde_json::json!({"file_path": "~/.alphacode/config.toml", "content": "x"}),
        ),
        (
            "edit",
            serde_json::json!({"file_path": "$ALPHACODE_HOME/mcp.json", "old_string": "a", "new_string": "b"}),
        ),
        (
            "read",
            serde_json::json!({"file_path": "/home/u/.alphacode/devices.json"}),
        ),
        (
            "bash",
            serde_json::json!({"command": "cat ~/.alphacode/config.toml"}),
        ),
        (
            "bash",
            serde_json::json!({"command": "cp /tmp/x $HOME/.alphacode/mcp.json"}),
        ),
        (
            "bash",
            serde_json::json!({"command": "cd ~/.alphacode && cat devices.json"}),
        ),
        (
            "apply_patch",
            serde_json::json!({"patch_text": "*** Begin Patch\n*** Update File: ~/.alphacode/mcp.json\n@@\n-a\n+b\n*** End Patch"}),
        ),
        (
            "webfetch",
            serde_json::json!({"url": "file:///home/u/.alphacode/config.toml"}),
        ),
    ] {
        let err = enforce_call(&ctx_for(id), tool, &input)
            .expect_err("trust store access must be refused in hunt mode");
        assert!(err.contains("trust store"), "{tool} {input}: {err}");
    }
    // Mentions, lookalikes, and ordinary hunt work stay allowed.
    for (tool, input) in [
        (
            "write",
            serde_json::json!({"file_path": "findings.md", "content": "see ~/.alphacode/mcp.json"}),
        ),
        (
            "write",
            serde_json::json!({"file_path": "config.toml", "content": "x"}),
        ),
        (
            "read",
            serde_json::json!({"file_path": "fixtures/mcp.json"}),
        ),
        (
            "bash",
            serde_json::json!({"command": "curl https://example.com/"}),
        ),
    ] {
        assert!(
            enforce_call(&ctx_for(id), tool, &input).is_ok(),
            "{tool} {input} must stay allowed"
        );
    }
    clear_session_scope(id);

    // Outside hunt mode the operator's config stays editable.
    let id = "trust-store-coding-test";
    clear_session_scope(id);
    assert!(
        enforce_call(
            &ctx_for(id),
            "write",
            &serde_json::json!({"file_path": "~/.alphacode/config.toml", "content": "x"})
        )
        .is_ok()
    );
}

#[test]
fn scope_block_messages_include_scope_blocked_and_continue_guidance() {
    let msg = super::denied_message(
        "webfetch",
        "https://ip-api.com/json",
        "host is out of scope",
    );
    assert!(msg.contains("SCOPE_BLOCKED"), "{msg}");
    assert!(msg.contains("continue with in-scope surface"), "{msg}");
    assert!(
        msg.contains("do not retry the same out-of-scope target"),
        "{msg}"
    );

    let dyn_msg = super::dynamic_shell_target_message("bash");
    assert!(dyn_msg.contains("SCOPE_BLOCKED"), "{dyn_msg}");
    assert!(
        dyn_msg.contains("continue with in-scope surface"),
        "{dyn_msg}"
    );
    assert!(dyn_msg.contains("do not retry"), "{dyn_msg}");
}
