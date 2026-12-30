//! Depth tests for swarm channel-index invariants, role/status wire
//! compatibility, completion-report normalization boundaries, and the
//! instruction-appending helpers' idempotency.

use super::*;
use crate::alphacode_plan::PlanItem;
use std::path::PathBuf;

fn plan_item(content: &str) -> PlanItem {
    PlanItem {
        id: content.to_string(),
        content: content.to_string(),
        status: "queued".to_string(),
        priority: "normal".to_string(),
        subsystem: None,
        file_scope: Vec::new(),
        blocked_by: Vec::new(),
        assigned_to: None,
    }
}

#[test]
fn channel_index_dedups_repeated_subscriptions() {
    let mut index = ChannelIndex::default();
    index.subscribe("w1", "swarm-a", "build");
    index.subscribe("w1", "swarm-a", "build");
    index.subscribe("w1", "swarm-a", "build");
    assert_eq!(index.members("swarm-a", "build"), ["w1"]);
    assert_eq!(index.channels_for_session("w1", "swarm-a"), ["build"]);
}

#[test]
fn channel_index_isolates_swarms_and_channels() {
    let mut index = ChannelIndex::default();
    index.subscribe("w1", "swarm-a", "build");
    index.subscribe("w1", "swarm-b", "build");
    index.subscribe("w2", "swarm-a", "tests");
    assert_eq!(index.members("swarm-a", "build"), ["w1"]);
    assert_eq!(index.members("swarm-b", "build"), ["w1"]);
    assert_eq!(index.members("swarm-a", "tests"), ["w2"]);
    assert!(index.members("swarm-b", "tests").is_empty());
    assert!(index.members("no-such-swarm", "build").is_empty());
    assert_eq!(index.channels_for_session("w1", "swarm-a"), ["build"]);
    assert_eq!(index.channels_for_session("w1", "swarm-b"), ["build"]);
    assert!(index.channels_for_session("ghost", "swarm-a").is_empty());
}

#[test]
fn channel_index_members_are_sorted() {
    let mut index = ChannelIndex::default();
    for session in ["worker-9", "worker-1", "worker-5"] {
        index.subscribe(session, "swarm-a", "build");
    }
    assert_eq!(
        index.members("swarm-a", "build"),
        ["worker-1", "worker-5", "worker-9"]
    );
}

#[test]
fn channel_index_unsubscribe_prunes_empty_maps() {
    let mut index = ChannelIndex::default();
    index.subscribe("w1", "swarm-a", "build");
    index.subscribe("w1", "swarm-a", "tests");
    index.subscribe("w2", "swarm-a", "build");

    index.unsubscribe("w1", "swarm-a", "build");
    assert_eq!(index.members("swarm-a", "build"), ["w2"]);
    assert_eq!(index.channels_for_session("w1", "swarm-a"), ["tests"]);

    index.unsubscribe("w1", "swarm-a", "tests");
    index.unsubscribe("w2", "swarm-a", "build");
    // No empty shells left in either direction of the index.
    assert!(
        index.by_swarm_channel.is_empty(),
        "{:?}",
        index.by_swarm_channel
    );
    assert!(index.by_session.is_empty(), "{:?}", index.by_session);
    assert_eq!(index, ChannelIndex::default());
}

#[test]
fn channel_index_unsubscribe_unknown_is_a_noop() {
    let mut index = ChannelIndex::default();
    index.subscribe("w1", "swarm-a", "build");
    let before = index.clone();
    index.unsubscribe("ghost", "swarm-a", "build");
    index.unsubscribe("w1", "swarm-b", "build");
    index.unsubscribe("w1", "swarm-a", "tests");
    assert_eq!(index, before);
}

#[test]
fn channel_index_remove_session_cleans_every_swarm() {
    let mut index = ChannelIndex::default();
    index.subscribe("w1", "swarm-a", "build");
    index.subscribe("w1", "swarm-b", "tests");
    index.subscribe("w2", "swarm-a", "build");
    index.remove_session("w1");
    assert_eq!(index.members("swarm-a", "build"), ["w2"]);
    assert!(index.members("swarm-b", "tests").is_empty());
    assert!(!index.by_swarm_channel.contains_key("swarm-b"));
    assert!(!index.by_session.contains_key("w1"));
    // Removing again is harmless.
    index.remove_session("w1");
    assert_eq!(index.members("swarm-a", "build"), ["w2"]);
}

#[test]
fn channel_index_remove_session_fallback_sweeps_orphaned_entries() {
    // Simulate a partially-cleaned index: forward entries exist but the
    // reverse map lost the session. Removal must still sweep them.
    let mut index = ChannelIndex::default();
    index.subscribe("w1", "swarm-a", "build");
    index.subscribe("w2", "swarm-a", "build");
    index.by_session.remove("w1");
    index.remove_session("w1");
    assert_eq!(index.members("swarm-a", "build"), ["w2"]);
}

#[test]
fn swarm_role_wire_compatibility() {
    for (role, json) in [
        (SwarmRole::Agent, "\"agent\""),
        (SwarmRole::Coordinator, "\"coordinator\""),
        (SwarmRole::Other("observer".to_string()), "\"observer\""),
    ] {
        assert_eq!(serde_json::to_string(&role).unwrap(), json);
        let back: SwarmRole = serde_json::from_str(json).unwrap();
        assert_eq!(back, role);
    }
    // Matching is exact and case-sensitive; anything else is preserved.
    assert_eq!(
        SwarmRole::from("Agent".to_string()),
        SwarmRole::Other("Agent".to_string())
    );
    assert_eq!(
        SwarmRole::from(String::new()),
        SwarmRole::Other(String::new())
    );
    // Non-string JSON is an error.
    assert!(serde_json::from_str::<SwarmRole>("3").is_err());
    assert!(serde_json::from_str::<SwarmRole>("null").is_err());
}

#[test]
fn swarm_lifecycle_status_wire_compatibility() {
    let cases = [
        (SwarmLifecycleStatus::Spawned, "spawned"),
        (SwarmLifecycleStatus::Ready, "ready"),
        (SwarmLifecycleStatus::Running, "running"),
        (SwarmLifecycleStatus::RunningStale, "running_stale"),
        (SwarmLifecycleStatus::Completed, "completed"),
        (SwarmLifecycleStatus::Done, "done"),
        (SwarmLifecycleStatus::Failed, "failed"),
        (SwarmLifecycleStatus::Stopped, "stopped"),
        (SwarmLifecycleStatus::Crashed, "crashed"),
        (SwarmLifecycleStatus::Queued, "queued"),
        (SwarmLifecycleStatus::Blocked, "blocked"),
        (SwarmLifecycleStatus::Pending, "pending"),
        (SwarmLifecycleStatus::Todo, "todo"),
    ];
    for (status, wire) in cases {
        assert_eq!(status.as_str(), wire);
        assert_eq!(
            serde_json::to_string(&status).unwrap(),
            format!("\"{wire}\"")
        );
        let back: SwarmLifecycleStatus = serde_json::from_str(&format!("\"{wire}\"")).unwrap();
        assert_eq!(back, status);
    }
    // Unknown future statuses survive a round trip verbatim.
    let future: SwarmLifecycleStatus = serde_json::from_str("\"hibernating\"").unwrap();
    assert_eq!(
        future,
        SwarmLifecycleStatus::Other("hibernating".to_string())
    );
    assert_eq!(serde_json::to_string(&future).unwrap(), "\"hibernating\"");
    // Hyphenated spelling is a different (unknown) status.
    assert_eq!(
        SwarmLifecycleStatus::from("running-stale".to_string()),
        SwarmLifecycleStatus::Other("running-stale".to_string())
    );
}

#[test]
fn member_record_round_trips_and_defaults_new_fields() {
    let record = SwarmMemberRecord {
        session_id: "s1".to_string(),
        working_dir: Some(PathBuf::from("/repo")),
        swarm_id: Some("swarm-a".to_string()),
        swarm_enabled: true,
        status: SwarmLifecycleStatus::Running,
        detail: None,
        task_label: Some("fix parser".to_string()),
        friendly_name: Some("worker one".to_string()),
        report_back_to_session_id: Some("coord".to_string()),
        latest_completion_report: None,
        role: SwarmRole::Agent,
        is_headless: true,
    };
    let value = serde_json::to_value(&record).unwrap();
    assert_eq!(value["status"], "running");
    assert_eq!(value["role"], "agent");
    // Absent completion report is omitted, not null.
    assert!(value.get("latest_completion_report").is_none());
    let back: SwarmMemberRecord = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(back, record);

    // Records written before task_label/latest_completion_report existed load.
    let mut legacy = value;
    legacy.as_object_mut().unwrap().remove("task_label");
    let back: SwarmMemberRecord = serde_json::from_value(legacy).unwrap();
    assert_eq!(back.task_label, None);
    assert_eq!(back.latest_completion_report, None);

    // But core identity fields are required.
    let mut broken = serde_json::to_value(&record).unwrap();
    broken.as_object_mut().unwrap().remove("session_id");
    assert!(serde_json::from_value::<SwarmMemberRecord>(broken).is_err());
}

#[test]
fn tldr_boundaries_are_exact() {
    let at_limit = "x".repeat(SWARM_TLDR_REQUIRED_OVER_CHARS);
    assert_eq!(validate_swarm_tldr(None, &at_limit, "msg"), Ok(None));
    let over = "x".repeat(SWARM_TLDR_REQUIRED_OVER_CHARS + 1);
    assert!(validate_swarm_tldr(None, &over, "msg").is_err());

    let max_tldr = "y".repeat(MAX_SWARM_TLDR_CHARS);
    assert_eq!(
        validate_swarm_tldr(Some(&max_tldr), &over, "msg"),
        Ok(Some(max_tldr))
    );
    // A tldr is accepted (and normalized) even when not required.
    assert_eq!(
        validate_swarm_tldr(Some("  short\n summary "), "tiny", "msg"),
        Ok(Some("short summary".to_string()))
    );
    // Length is counted in chars, not bytes.
    let unicode_tldr = "界".repeat(MAX_SWARM_TLDR_CHARS);
    assert!(validate_swarm_tldr(Some(&unicode_tldr), &over, "msg").is_ok());
    let unicode_over = "界".repeat(MAX_SWARM_TLDR_CHARS + 1);
    assert!(validate_swarm_tldr(Some(&unicode_over), &over, "msg").is_err());
    // Body length is also char-based.
    let unicode_body = "界".repeat(SWARM_TLDR_REQUIRED_OVER_CHARS);
    assert_eq!(validate_swarm_tldr(None, &unicode_body, "msg"), Ok(None));
}

#[test]
fn task_label_length_boundaries_and_unicode() {
    let exact = "a".repeat(MAX_SWARM_TASK_LABEL_CHARS);
    assert_eq!(derive_swarm_task_label(&exact), Some(exact));
    let over = "a".repeat(MAX_SWARM_TASK_LABEL_CHARS + 1);
    let label = derive_swarm_task_label(&over).unwrap();
    assert_eq!(label.chars().count(), MAX_SWARM_TASK_LABEL_CHARS);
    assert!(label.ends_with('…'));
    assert_eq!(label.matches('a').count(), MAX_SWARM_TASK_LABEL_CHARS - 1);

    // Multibyte text truncates on a char boundary.
    let unicode = "界".repeat(60);
    let label = derive_swarm_task_label(&unicode).unwrap();
    assert_eq!(label.chars().count(), MAX_SWARM_TASK_LABEL_CHARS);
    assert!(label.ends_with('…'));
}

#[test]
fn task_label_prefix_stripping_rules() {
    assert_eq!(
        derive_swarm_task_label("> - nested marker:"),
        Some("nested marker".to_string())
    );
    assert_eq!(
        derive_swarm_task_label("**bold task**"),
        Some("bold task**".to_string())
    );
    assert_eq!(derive_swarm_task_label("task::"), Some("task".to_string()));
    // Only the first non-empty line is considered, even if it strips to
    // nothing and a later line has content.
    assert_eq!(derive_swarm_task_label("###\nreal task"), None);
    // Internal colons survive.
    assert_eq!(
        derive_swarm_task_label("fix: the parser"),
        Some("fix: the parser".to_string())
    );
}

#[test]
fn structured_report_sections_compose_without_blank_leads() {
    assert_eq!(
        format_structured_completion_report("done", None, None),
        "done"
    );
    assert_eq!(
        format_structured_completion_report(" done ", Some(" tests pass "), None),
        "done\n\nValidation:\ntests pass"
    );
    assert_eq!(
        format_structured_completion_report("done", None, Some("needs review")),
        "done\n\nFollow-ups/blockers:\nneeds review"
    );
    assert_eq!(
        format_structured_completion_report("done", Some("v"), Some("f")),
        "done\n\nValidation:\nv\n\nFollow-ups/blockers:\nf"
    );
    // Blank sections are dropped entirely.
    assert_eq!(
        format_structured_completion_report("done", Some("  "), Some("")),
        "done"
    );
    // Empty message does not leave leading blank lines before sections.
    assert_eq!(
        format_structured_completion_report("", Some("v"), None),
        "Validation:\nv"
    );
    assert_eq!(format_structured_completion_report("  ", None, None), "");
}

#[test]
fn normalize_report_exact_limit_and_whitespace_collapse() {
    assert_eq!(normalize_completion_report(None), None);
    let exact = "x".repeat(MAX_SWARM_COMPLETION_REPORT_CHARS);
    assert_eq!(
        normalize_completion_report(Some(exact.clone())),
        Some(exact)
    );
    // Collapse happens before the length check: a report that is only
    // over the limit because of whitespace runs is kept whole.
    let spaced = format!("{}   \n\n  {}", "a".repeat(2000), "b".repeat(1990));
    let normalized = normalize_completion_report(Some(spaced)).unwrap();
    assert_eq!(normalized.chars().count(), 2000 + 1 + 1990);
    assert!(!normalized.contains("truncated"));
    // Newlines and tabs collapse to single spaces.
    assert_eq!(
        normalize_completion_report(Some("a\n\nb\t c".to_string())),
        Some("a b c".to_string())
    );
}

#[test]
fn normalize_report_truncates_at_sentence_boundary() {
    let report = format!("{}. {}", "a".repeat(3000), "b".repeat(2000));
    let original_len = report.chars().count();
    let normalized = normalize_completion_report(Some(report)).unwrap();
    assert!(normalized.contains("[Report truncated by alphacode before delivery.]"));
    // Must actually shrink the over-limit report.
    assert!(normalized.chars().count() < original_len);
}

#[test]
fn normalize_report_truncates_at_space_when_no_sentence() {
    let report = format!("{} {}", "a".repeat(3000), "b".repeat(2000));
    let original_len = report.chars().count();
    let normalized = normalize_completion_report(Some(report)).unwrap();
    let suffix = "\n\n[Report truncated by alphacode before delivery.]";
    assert!(normalized.ends_with(suffix));
    // Must cut at a word boundary (keep the whole first token, drop the rest).
    // The fixed suffix contains 'a' and 'b' characters itself, so count the body.
    let body = normalized.strip_suffix(suffix).unwrap();
    assert_eq!(body, "a".repeat(3000));
    assert!(normalized.chars().count() < original_len);
}

#[test]
fn normalize_report_handles_unicode_over_limit() {
    let report = "界".repeat(MAX_SWARM_COMPLETION_REPORT_CHARS + 500);
    let normalized = normalize_completion_report(Some(report)).unwrap();
    assert!(normalized.ends_with("[Report truncated by alphacode before delivery.]"));
    assert!(
        normalized.chars().count() < MAX_SWARM_COMPLETION_REPORT_CHARS + 500,
        "must actually shrink: {}",
        normalized.chars().count()
    );
}

#[test]
fn normalize_report_truncates_long_token_without_whitespace() {
    let report = "a".repeat(6000);
    let original_len = report.chars().count();
    let normalized = normalize_completion_report(Some(report)).unwrap();
    assert!(normalized.ends_with("[Report truncated by alphacode before delivery.]"));
    assert!(normalized.chars().count() < original_len);
    assert!(normalized.is_char_boundary(normalized.len()));
}

#[test]
fn completion_notification_covers_status_matrix() {
    let ready = completion_notification_message("w1", "ready", Some("all  done\nhere"));
    assert!(ready.starts_with("Agent w1 finished their work and is ready for more."));
    assert!(ready.contains("Report:\nall done here"), "{ready}");
    assert!(
        ready.contains("assign_task to give them more work"),
        "{ready}"
    );

    let ready_bare = completion_notification_message("w1", "ready", None);
    assert!(ready_bare.contains("No final report."), "{ready_bare}");
    assert!(ready_bare.contains("inspect results"), "{ready_bare}");

    let failed = completion_notification_message("w2", "failed", Some("boom"));
    assert!(failed.starts_with("Agent w2 finished with status failed."));
    assert!(failed.contains("retry with guidance"), "{failed}");

    let stopped = completion_notification_message("w3", "stopped", None);
    assert!(stopped.starts_with("Agent w3 stopped."));
    assert!(stopped.contains("inspect results or stop"), "{stopped}");

    let crashed = completion_notification_message("w4", "crashed", None);
    assert!(crashed.starts_with("Agent w4 crashed while working."));
    assert!(crashed.contains("requeued automatically"), "{crashed}");

    // Unknown statuses use the generic completed wording.
    let other = completion_notification_message("w5", "hibernating", Some("ok"));
    assert!(other.starts_with("Agent w5 completed their work."));
    let other_bare = completion_notification_message("w5", "hibernating", None);
    assert!(other_bare.contains("No final report."), "{other_bare}");
}

#[test]
fn append_instructions_handle_empty_and_marked_messages() {
    let from_empty = append_swarm_completion_report_instructions("");
    assert!(from_empty.starts_with("<system-reminder>"), "{from_empty}");
    assert!(from_empty.contains(SWARM_COMPLETION_REPORT_MARKER));

    let padded = append_swarm_completion_report_instructions("do work   \n\n");
    assert!(
        padded.starts_with("do work\n\n<system-reminder>"),
        "{padded}"
    );

    // Marker anywhere in the body suppresses re-appending.
    let marked = format!("note: {SWARM_COMPLETION_REPORT_MARKER} already");
    assert_eq!(append_swarm_completion_report_instructions(&marked), marked);
}

#[test]
fn deep_instructions_empty_message_and_case_insensitive_opt_out() {
    let from_empty = append_deep_node_instructions("", "node-1");
    assert!(from_empty.starts_with("<system-reminder>"), "{from_empty}");
    assert!(from_empty.contains("node-1"));

    let opted_out =
        append_deep_node_instructions("Bounded audit. DO NOT EXPAND THIS NODE please.", "node-2");
    assert!(opted_out.contains("non-expandable"), "{opted_out}");
    assert!(!opted_out.contains("action=\"expand_node\""), "{opted_out}");

    let gate = append_deep_gate_instructions("", "gate-1", &[], &["sib-1".to_string()]);
    assert!(gate.contains("PRIORITY"), "{gate}");
    assert!(!gate.contains("AUDIT SCOPE"), "{gate}");
    assert!(gate.contains("sib-1"), "{gate}");
}

#[test]
fn summarize_plan_items_boundaries() {
    assert_eq!(summarize_plan_items(&[], 5), "no items");
    let items = vec![plan_item("a"), plan_item("b"), plan_item("c")];
    assert_eq!(summarize_plan_items(&items, 3), "a; b; c");
    assert_eq!(summarize_plan_items(&items, 10), "a; b; c");
    // A zero cap still shows one item rather than an empty summary.
    assert_eq!(summarize_plan_items(&items, 0), "a (+2 more)");
    assert_eq!(summarize_plan_items(&items, 1), "a (+2 more)");
}

#[test]
fn truncate_detail_pending_space_at_limit() {
    // The space that would land exactly on the limit still counts as
    // truncation once more content follows.
    assert_eq!(truncate_detail("abc def", 4), "a...");
    assert_eq!(truncate_detail("abc", 4), "abc");
    assert_eq!(truncate_detail("   \n\t  ", 10), "");
    assert_eq!(truncate_detail("a  b", 10), "a b");
    // Trailing whitespace never triggers the ellipsis.
    assert_eq!(truncate_detail("abcd   ", 4), "abcd");
}

#[test]
fn short_session_id_exact_boundaries() {
    assert_eq!(short_session_id("12345678"), "12345678");
    assert_eq!(short_session_id("123456789"), "12345678");
    assert_eq!(short_session_id("1234567"), "1234567");
}
