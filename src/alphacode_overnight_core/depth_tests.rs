//! Depth tests for overnight command parsing, scheduling phases, task-card
//! aggregation, HTML rendering, and manifest/event serialization contracts.

use super::prompts::{next_prompt_label, overnight_phase, relative_time, time_relation_to_target};
use super::*;
use chrono::TimeZone;
use std::path::PathBuf;

fn at(hour: u32, minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 1, hour, minute, 0).unwrap()
}

/// Manifest for a run starting 22:00, handoff-ready 05:30 next day is too
/// fancy; keep one calendar day: start 00:00, handoff 07:30, target 08:00,
/// grace until 09:00.
fn manifest() -> OvernightManifest {
    OvernightManifest {
        version: OVERNIGHT_VERSION,
        run_id: "run-1".to_string(),
        parent_session_id: "parent".to_string(),
        coordinator_session_id: "coord".to_string(),
        coordinator_session_name: "Coordinator".to_string(),
        started_at: at(0, 0),
        target_wake_at: at(8, 0),
        handoff_ready_at: at(7, 30),
        post_wake_grace_until: at(9, 0),
        morning_report_posted_at: None,
        auto_poke_checkpoint: None,
        completed_at: None,
        cancel_requested_at: None,
        status: OvernightRunStatus::Running,
        mission: Some("fix the parser".to_string()),
        working_dir: Some("/repo".to_string()),
        provider_name: "provider-a".to_string(),
        model: "model-a".to_string(),
        max_agents_guidance: 2,
        process_id: 4242,
        run_dir: PathBuf::from("/runs/run-1"),
        events_path: PathBuf::from("/runs/run-1/events.jsonl"),
        human_log_path: PathBuf::from("/runs/run-1/log.md"),
        review_path: PathBuf::from("/runs/run-1/review.html"),
        review_notes_path: PathBuf::from("/runs/run-1/notes.md"),
        preflight_path: PathBuf::from("/runs/run-1/preflight.json"),
        task_cards_dir: PathBuf::from("/runs/run-1/task-cards"),
        issue_drafts_dir: PathBuf::from("/runs/run-1/issues"),
        validation_dir: PathBuf::from("/runs/run-1/validation"),
        last_activity_at: at(1, 0),
    }
}

fn event(kind: &str, summary: &str, meaningful: bool) -> OvernightEvent {
    OvernightEvent {
        timestamp: at(2, 0),
        run_id: "run-1".to_string(),
        session_id: None,
        kind: kind.to_string(),
        summary: summary.to_string(),
        details: serde_json::Value::Null,
        meaningful,
    }
}

fn card(id: &str, status: &str) -> OvernightTaskCard {
    OvernightTaskCard {
        id: id.to_string(),
        title: format!("Task {id}"),
        status: status.to_string(),
        ..Default::default()
    }
}

#[test]
fn command_help_and_subcommand_aliases() {
    for input in [
        "/overnight",
        "/overnight help",
        "/overnight --help",
        "/overnight -h",
    ] {
        assert_eq!(
            parse_overnight_command(input),
            Some(Ok(OvernightCommand::Help)),
            "{input}"
        );
    }
    assert_eq!(
        parse_overnight_command("/overnight status"),
        Some(Ok(OvernightCommand::Status))
    );
    assert_eq!(
        parse_overnight_command("/overnight log"),
        Some(Ok(OvernightCommand::Log))
    );
    for alias in ["/overnight review", "/overnight open"] {
        assert_eq!(
            parse_overnight_command(alias),
            Some(Ok(OvernightCommand::Review)),
            "{alias}"
        );
    }
    for alias in ["/overnight cancel", "/overnight stop"] {
        assert_eq!(
            parse_overnight_command(alias),
            Some(Ok(OvernightCommand::Cancel)),
            "{alias}"
        );
    }
    // Trailing whitespace is trimmed before matching.
    assert_eq!(
        parse_overnight_command("/overnight status  "),
        Some(Ok(OvernightCommand::Status))
    );
    // Not an overnight command at all.
    assert_eq!(parse_overnight_command("/other status"), None);
    assert_eq!(parse_overnight_command("overnight status"), None);
    assert_eq!(parse_overnight_command(""), None);
}

#[test]
fn command_subcommands_reject_trailing_arguments() {
    for input in [
        "/overnight status extra",
        "/overnight log extra",
        "/overnight review extra",
        "/overnight cancel extra",
    ] {
        let err = parse_overnight_command(input)
            .expect("command recognized")
            .expect_err("trailing args rejected");
        assert_eq!(err, overnight_usage(), "{input}");
    }
}

#[test]
fn command_start_parses_duration_and_mission() {
    assert_eq!(
        parse_overnight_command("/overnight 8h"),
        Some(Ok(OvernightCommand::Start {
            duration: OvernightDuration { minutes: 480 },
            mission: None,
        }))
    );
    assert_eq!(
        parse_overnight_command("/overnight 90m fix the flaky parser test"),
        Some(Ok(OvernightCommand::Start {
            duration: OvernightDuration { minutes: 90 },
            mission: Some("fix the flaky parser test".to_string()),
        }))
    );
    // Bare number means hours; inner mission spacing is preserved.
    assert_eq!(
        parse_overnight_command("/overnight 2 fix  two  things"),
        Some(Ok(OvernightCommand::Start {
            duration: OvernightDuration { minutes: 120 },
            mission: Some("fix  two  things".to_string()),
        }))
    );
    // A bad duration surfaces as an error, not a silent default.
    let err = parse_overnight_command("/overnight soon fix things")
        .expect("command recognized")
        .expect_err("bad duration rejected");
    assert!(err.contains("Invalid overnight duration `soon`"), "{err}");
}

#[test]
fn duration_units_fraction_and_rounding() {
    assert_eq!(parse_duration("1").unwrap().minutes, 60);
    assert_eq!(parse_duration("1.5h").unwrap().minutes, 90);
    assert_eq!(parse_duration("0.25h").unwrap().minutes, 15);
    assert_eq!(parse_duration("45m").unwrap().minutes, 45);
    assert_eq!(parse_duration(" 30m ").unwrap().minutes, 30);
    // Sub-minute values round to the nearest minute.
    assert_eq!(parse_duration("0.5m").unwrap().minutes, 1);
    assert_eq!(parse_duration("1.4m").unwrap().minutes, 1);
    assert_eq!(parse_duration("1.6m").unwrap().minutes, 2);
    // Upper bound is exactly 90 days in either unit.
    assert_eq!(parse_duration("129600m").unwrap().minutes, 129_600);
    assert!(parse_duration("129601m").is_err());
}

#[test]
fn duration_rejects_non_positive_non_finite_and_garbage() {
    for input in [
        "", " ", "0", "0h", "0m", "-1h", "0.4m", "h", "m", "8H", "8d", "1h30m",
    ] {
        assert!(parse_duration(input).is_err(), "{input:?} must be rejected");
    }
    // f64 parsing accepts these spellings; the finite check must catch them.
    for input in ["infh", "NaNh", "infinity"] {
        let err = parse_duration(input).expect_err("non-finite rejected");
        assert!(err.contains("greater than zero"), "{input}: {err}");
    }
    let err = parse_duration("0").unwrap_err();
    assert!(err.contains("greater than zero"), "{err}");
    let err = parse_duration("999999h").unwrap_err();
    assert!(err.contains("between 1 minute and 90 days"), "{err}");
}

#[test]
fn run_status_labels_and_serde_names() {
    let cases = [
        (OvernightRunStatus::Running, "running", "\"running\""),
        (
            OvernightRunStatus::CancelRequested,
            "cancel requested",
            "\"cancel_requested\"",
        ),
        (OvernightRunStatus::Completed, "completed", "\"completed\""),
        (OvernightRunStatus::Failed, "failed", "\"failed\""),
    ];
    for (status, label, json) in cases {
        assert_eq!(status.label(), label);
        assert_eq!(serde_json::to_string(&status).unwrap(), json);
        let back: OvernightRunStatus = serde_json::from_str(json).unwrap();
        assert_eq!(back, status);
    }
    // Unknown persisted statuses are an error, never silently mapped.
    assert!(serde_json::from_str::<OvernightRunStatus>("\"paused\"").is_err());
}

#[test]
fn manifest_round_trips_and_omits_absent_optionals() {
    let m = manifest();
    let value = serde_json::to_value(&m).unwrap();
    for absent in [
        "morning_report_posted_at",
        "auto_poke_checkpoint",
        "completed_at",
        "cancel_requested_at",
    ] {
        assert!(value.get(absent).is_none(), "{absent} should be omitted");
    }
    assert_eq!(value["status"], "running");
    assert_eq!(value["mission"], "fix the parser");
    let back: OvernightManifest = serde_json::from_value(value).unwrap();
    assert_eq!(back.run_id, "run-1");
    assert_eq!(back.target_wake_at, at(8, 0));
    assert_eq!(back.max_agents_guidance, 2);
    assert_eq!(back.run_dir, PathBuf::from("/runs/run-1"));

    // A manifest written before optional fields existed still loads.
    let mut legacy = serde_json::to_value(&m).unwrap();
    let obj = legacy.as_object_mut().unwrap();
    obj.remove("mission");
    obj.remove("working_dir");
    let back: OvernightManifest = serde_json::from_value(legacy).unwrap();
    assert_eq!(back.mission, None);
    assert_eq!(back.working_dir, None);
}

#[test]
fn checkpoint_stopped_defaults_false_for_legacy_json() {
    let json = serde_json::json!({
        "run_id": "run-1",
        "last_fingerprint": {
            "run_id": "run-1", "status": "running",
            "last_activity_at": "2026-06-01T01:00:00Z",
            "events_len": 3, "task_total": 2, "task_completed": 1,
            "task_active": 1, "task_blocked": 0, "task_validated": 1,
            "session_message_count": 9, "review_notes_mtime": null,
            "validation_files": 1
        },
        "stalled_turns": 1, "error_turns": 0, "total_pokes_sent": 4,
        "diagnostic_sent": false, "morning_report_poked": false,
        "final_wrap_poked": false
    });
    let checkpoint: OvernightAutoPokeCheckpoint = serde_json::from_value(json).unwrap();
    assert!(!checkpoint.stopped);
    assert_eq!(checkpoint.total_pokes_sent, 4);
    assert_eq!(checkpoint.last_fingerprint.events_len, 3);

    // Fingerprint equality is field-sensitive (dedup of pokes depends on it).
    let mut other = checkpoint.last_fingerprint.clone();
    assert_eq!(other, checkpoint.last_fingerprint);
    other.events_len += 1;
    assert_ne!(other, checkpoint.last_fingerprint);
}

#[test]
fn event_defaults_fill_missing_details_and_meaningful() {
    let ev: OvernightEvent = serde_json::from_value(serde_json::json!({
        "timestamp": "2026-06-01T02:00:00Z",
        "run_id": "run-1",
        "kind": "heartbeat",
        "summary": "alive"
    }))
    .unwrap();
    assert_eq!(ev.session_id, None);
    assert_eq!(ev.details, serde_json::Value::Null);
    assert!(!ev.meaningful);
    // session_id is omitted from output when absent.
    let value = serde_json::to_value(&ev).unwrap();
    assert!(value.get("session_id").is_none());
}

#[test]
fn task_status_buckets_normalize_case_hyphens_and_spaces() {
    for status in [
        "done",
        "Complete",
        "COMPLETED",
        "fixed",
        "validated",
        "merged",
    ] {
        assert_eq!(task_status_bucket(status), "completed", "{status}");
    }
    for status in [
        "active",
        "running",
        "in-progress",
        "in progress",
        "working",
        "verifying",
        "planned",
    ] {
        assert_eq!(task_status_bucket(status), "active", "{status}");
    }
    for status in ["blocked", "needs-user", "waiting"] {
        assert_eq!(task_status_bucket(status), "blocked", "{status}");
    }
    for status in ["deferred", "queued", "backlog", "todo"] {
        assert_eq!(task_status_bucket(status), "deferred", "{status}");
    }
    for status in ["failed", "error", "abandoned"] {
        assert_eq!(task_status_bucket(status), "failed", "{status}");
    }
    for status in ["skipped", "rejected", "not started"] {
        assert_eq!(task_status_bucket(status), "skipped", "{status}");
    }
    for status in ["", "  ", "mystery", "done-ish"] {
        assert_eq!(task_status_bucket(status), "unknown", "{status:?}");
    }
    assert_eq!(task_status_bucket("  Done  "), "completed");
}

#[test]
fn summarize_task_cards_counts_every_bucket() {
    let mut validated = card("a", "completed");
    validated.validation.result = Some("all tests passed".to_string());
    validated.risk = Some("HIGH - touches auth".to_string());
    let mut risky = card("b", "active");
    risky.risk = Some("high".to_string());
    let cards = vec![
        validated,
        risky,
        card("c", "blocked"),
        card("d", "queued"),
        card("e", "failed"),
        card("f", "skipped"),
        card("g", "???"),
        card("h", ""),
    ];
    let summary = summarize_task_cards_slice(&cards);
    assert_eq!(summary.total, 8);
    assert_eq!(summary.counts.completed, 1);
    assert_eq!(summary.counts.active, 1);
    assert_eq!(summary.counts.blocked, 1);
    assert_eq!(summary.counts.deferred, 1);
    assert_eq!(summary.counts.failed, 1);
    assert_eq!(summary.counts.skipped, 1);
    assert_eq!(summary.counts.unknown, 2);
    assert_eq!(summary.validated, 1);
    assert_eq!(summary.high_risk, 2);
    // Latest card wins for the headline, with blank status shown as unknown.
    assert_eq!(summary.latest_title.as_deref(), Some("Task h"));
    assert_eq!(summary.latest_status.as_deref(), Some("unknown"));
}

#[test]
fn summarize_empty_cards_is_zeroed() {
    let summary = summarize_task_cards_slice(&[]);
    assert_eq!(summary, OvernightTaskCardSummary::default());
    assert_eq!(summary.latest_title, None);
}

#[test]
fn task_card_title_and_validation_fallbacks() {
    let mut c = card("id-9", "active");
    assert_eq!(task_card_title(&c), "Task id-9");
    c.title = "   ".to_string();
    assert_eq!(task_card_title(&c), "id-9");
    c.id = " ".to_string();
    assert_eq!(task_card_title(&c), "untitled task");

    for result in ["passed", "PASS", "success", "validated ok", "ok", "OK"] {
        c.validation.result = Some(result.to_string());
        assert!(task_card_validated(&c), "{result}");
    }
    for result in ["", "failed", "okay", "pending", "not run"] {
        c.validation.result = Some(result.to_string());
        assert!(!task_card_validated(&c), "{result:?}");
    }
    c.validation.result = None;
    assert!(!task_card_validated(&c));
}

#[test]
fn task_card_serde_defaults_for_sparse_json() {
    let c: OvernightTaskCard =
        serde_json::from_value(serde_json::json!({"id": "x", "status": "active"})).unwrap();
    assert_eq!(c.title, "");
    assert_eq!(c.priority, None);
    assert!(c.before.evidence.is_empty());
    assert!(c.followups.is_empty());
    let empty: OvernightTaskCard = serde_json::from_value(serde_json::json!({})).unwrap();
    assert_eq!(task_card_title(&empty), "untitled task");
}

#[test]
fn event_class_precedence_and_case_sensitivity() {
    assert_eq!(event_class("run_failed"), "bad");
    assert_eq!(event_class("cancel_requested"), "bad");
    // Failure wins over completion wording in the same kind.
    assert_eq!(event_class("cancel_completed"), "bad");
    assert_eq!(event_class("usage_warning"), "warn");
    assert_eq!(event_class("handoff_ready"), "warn");
    assert_eq!(event_class("run_started"), "ok");
    assert_eq!(event_class("task_completed"), "ok");
    assert_eq!(event_class("heartbeat"), "info");
    // Matching is case-sensitive: shouty kinds classify as info.
    assert_eq!(event_class("FAILED"), "info");
}

#[test]
fn html_escape_covers_all_metacharacters_in_order() {
    assert_eq!(
        html_escape("<a href=\"x\">&'</a>"),
        "&lt;a href=&quot;x&quot;&gt;&amp;&#39;&lt;/a&gt;"
    );
    // Ampersand is escaped first, so pre-escaped text is not double-decoded.
    assert_eq!(html_escape("&lt;"), "&amp;lt;");
    assert_eq!(html_escape("plain"), "plain");
}

#[test]
fn render_task_cards_html_reverses_order_and_escapes() {
    let empty = render_task_cards_html(&[]);
    assert!(empty.contains("No structured task cards"), "{empty}");

    let mut first = card("1", "completed");
    first.title = "<script>alert(1)</script>".to_string();
    first.after.files_changed = vec!["src/a.rs".to_string(), "  ".to_string()];
    let second = card("2", "active");
    let html = render_task_cards_html(&[first, second]);
    // Newest card first.
    assert!(
        html.find("Task 2").unwrap() < html.find("&lt;script&gt;").unwrap(),
        "{html}"
    );
    assert!(!html.contains("<script>alert"), "title must be escaped");
    assert!(html.contains("<li>src/a.rs</li>"));
    // Blank list entries are dropped, not rendered as empty bullets.
    assert!(!html.contains("<li></li>"));
}

#[test]
fn task_card_meta_joins_present_fields_only() {
    let mut c = card("1", "active");
    assert_eq!(task_card_meta(&c), "");
    c.priority = Some(" high ".to_string());
    c.source = Some("  ".to_string());
    c.risk = Some("low".to_string());
    c.updated_at = Some("2026-06-01".to_string());
    assert_eq!(
        task_card_meta(&c),
        " priority: high · risk: low · updated: 2026-06-01"
    );
}

#[test]
fn push_helpers_skip_blank_values() {
    let mut out = String::new();
    push_optional_task_paragraph(&mut out, "Why", None);
    push_optional_task_paragraph(&mut out, "Why", Some("   "));
    push_list(&mut out, "Files", &[]);
    push_list(&mut out, "Files", &[" ".to_string()]);
    assert_eq!(out, "");

    push_optional_task_paragraph(&mut out, "Why <now>", Some(" because "));
    assert_eq!(out, "<p><strong>Why &lt;now&gt;</strong>: because</p>\n");
    let mut out = String::new();
    push_list(&mut out, "Files", &["a.rs".to_string(), "b.rs".to_string()]);
    assert_eq!(
        out,
        "<p><strong>Files</strong></p>\n<ul>\n<li>a.rs</li>\n<li>b.rs</li>\n</ul>\n"
    );
}

#[test]
fn timeline_keeps_last_n_events_in_chronological_order() {
    let events = vec![
        event("run_started", "one", true),
        event("heartbeat", "<two>", false),
        event("run_failed", "three", true),
    ];
    let html = render_timeline_html(&events, 2);
    assert!(!html.contains("one"), "oldest event dropped: {html}");
    assert!(html.find("&lt;two&gt;").unwrap() < html.find("three").unwrap());
    assert!(html.contains("class=\"bad\""), "{html}");
    assert_eq!(render_timeline_html(&events, 0), "");
    assert_eq!(render_timeline_html(&[], 10), "");
}

#[test]
fn resource_and_git_summaries_handle_partial_data() {
    let full = ResourceSnapshot {
        memory_used_percent: Some(62.4),
        load_one: Some(3.25),
        cpu_count: Some(8),
        battery_percent: Some(81),
        battery_status: Some("charging".to_string()),
        ..Default::default()
    };
    assert_eq!(
        resource_summary(&full),
        "RAM 62%, load 3.2/8, battery 81% charging"
    );

    let empty = ResourceSnapshot::default();
    assert_eq!(
        resource_summary(&empty),
        "RAM unknown, load unknown, battery unknown"
    );

    // Load without a CPU count (or vice versa) is not half-reported.
    let half = ResourceSnapshot {
        load_one: Some(1.0),
        battery_percent: Some(50),
        ..Default::default()
    };
    assert_eq!(
        resource_summary(&half),
        "RAM unknown, load unknown, battery 50%"
    );

    let git = |branch: Option<&str>, dirty: Option<usize>, error: Option<&str>| GitSnapshot {
        captured_at: at(0, 0),
        branch: branch.map(str::to_string),
        dirty_count: dirty,
        dirty_summary: Vec::new(),
        error: error.map(str::to_string),
    };
    assert_eq!(git_summary(&git(Some("main"), Some(0), None)), "main clean");
    assert_eq!(
        git_summary(&git(Some("main"), Some(1), None)),
        "main with 1 dirty file"
    );
    assert_eq!(
        git_summary(&git(Some("main"), Some(3), None)),
        "main with 3 dirty files"
    );
    assert_eq!(git_summary(&git(None, None, None)), "unknown branch clean");
    // An error wins over branch/dirty data.
    assert_eq!(
        git_summary(&git(Some("main"), Some(3), Some("not a repo"))),
        "git unavailable (not a repo)"
    );
}

#[test]
fn format_minutes_boundaries() {
    assert_eq!(format_minutes(0), "0m");
    assert_eq!(format_minutes(59), "59m");
    assert_eq!(format_minutes(60), "1h");
    assert_eq!(format_minutes(61), "1h 1m");
    assert_eq!(format_minutes(480), "8h");
    assert_eq!(format_minutes(1440), "24h");
    assert_eq!(format_minutes(1501), "25h 1m");
}

#[test]
fn phase_transitions_follow_the_schedule() {
    let mut m = manifest();
    assert_eq!(overnight_phase(&m, at(7, 29)), "running");
    // Boundary instants belong to the next phase.
    assert_eq!(overnight_phase(&m, at(7, 30)), "wind-down");
    assert_eq!(overnight_phase(&m, at(7, 59)), "wind-down");
    assert_eq!(overnight_phase(&m, at(8, 0)), "morning report");
    m.morning_report_posted_at = Some(at(8, 5));
    assert_eq!(overnight_phase(&m, at(8, 30)), "post-wake");
    assert_eq!(overnight_phase(&m, at(9, 0)), "finalizing");
    assert_eq!(overnight_phase(&m, at(12, 0)), "finalizing");
}

#[test]
fn phase_terminal_statuses_override_the_clock() {
    let mut m = manifest();
    m.status = OvernightRunStatus::Completed;
    assert_eq!(overnight_phase(&m, at(1, 0)), "completed");
    m.status = OvernightRunStatus::Failed;
    assert_eq!(overnight_phase(&m, at(1, 0)), "failed");
    m.status = OvernightRunStatus::CancelRequested;
    assert_eq!(overnight_phase(&m, at(1, 0)), "cancelling");
}

#[test]
fn next_prompt_label_tracks_each_window() {
    let mut m = manifest();
    assert_eq!(
        next_prompt_label(&m, at(6, 30)),
        "handoff mode in 1h or after current turn"
    );
    assert_eq!(
        next_prompt_label(&m, at(7, 45)),
        "morning report in 15m or after current turn"
    );
    assert_eq!(
        next_prompt_label(&m, at(8, 0)),
        "morning report after current turn"
    );
    m.morning_report_posted_at = Some(at(8, 5));
    assert_eq!(
        next_prompt_label(&m, at(8, 30)),
        "final wrap by 09:00 UTC or after current turn"
    );
    assert_eq!(
        next_prompt_label(&m, at(9, 0)),
        "final wrap after current turn"
    );
    m.status = OvernightRunStatus::Completed;
    assert_eq!(next_prompt_label(&m, at(1, 0)), "none");
}

#[test]
fn relative_time_labels_both_directions() {
    let m = manifest();
    assert_eq!(time_relation_to_target(&m, at(6, 0)), "target in 2h");
    assert_eq!(time_relation_to_target(&m, at(8, 0)), "target in 0m");
    assert_eq!(
        time_relation_to_target(&m, at(9, 30)),
        "target passed 1h 30m ago"
    );
    assert_eq!(relative_time(at(1, 0), at(2, 30)), "1h 30m ago");
    assert_eq!(relative_time(at(2, 0), at(2, 0)), "0m ago");
    assert_eq!(relative_time(at(3, 0), at(2, 0)), "in 1h");
}

#[test]
fn progress_card_clamps_percent_and_picks_meaningful_event() {
    let m = manifest();
    let events = vec![
        event("task_completed", "meaningful one", true),
        event("heartbeat", "later noise", false),
    ];
    let card = build_progress_card_from_parts(&m, &events, None, &[], at(4, 0));
    assert_eq!(card.elapsed_label, "4h");
    assert_eq!(card.target_duration_label, "8h");
    assert_eq!(card.progress_percent, 50.0);
    assert_eq!(card.phase, "running");
    // The latest *meaningful* event wins over a later heartbeat.
    assert_eq!(card.latest_event_summary.as_deref(), Some("meaningful one"));
    assert_eq!(card.usage_risk, "pending");
    assert_eq!(card.usage_projection, "projection pending");
    assert_eq!(card.resources_summary, "resources pending");
    assert_eq!(card.completed_at, None);

    // Past the target, progress clamps at 100 rather than overflowing.
    let late = build_progress_card_from_parts(&m, &[], None, &[], at(20, 0));
    assert_eq!(late.progress_percent, 100.0);
    assert_eq!(late.latest_event_kind, None);
    // Before the start, elapsed floors at zero.
    let early = build_progress_card_from_parts(
        &m,
        &[],
        None,
        &[],
        Utc.with_ymd_and_hms(2026, 5, 31, 23, 0, 0).unwrap(),
    );
    assert_eq!(early.elapsed_label, "0m");
    assert_eq!(early.progress_percent, 0.0);
}

#[test]
fn progress_card_prefers_latest_resource_sample_over_preflight() {
    let m = manifest();
    let preflight = OvernightPreflight {
        captured_at: at(0, 0),
        usage: UsageProjection {
            captured_at: at(0, 0),
            risk: "low".to_string(),
            confidence: "high".to_string(),
            projected_delta_min_percent: None,
            projected_delta_max_percent: None,
            projected_end_min_percent: Some(40.0),
            projected_end_max_percent: Some(55.0),
            providers: Vec::new(),
            notes: Vec::new(),
        },
        resources: ResourceSnapshot {
            memory_used_percent: Some(10.0),
            ..Default::default()
        },
        git: GitSnapshot {
            captured_at: at(0, 0),
            branch: Some("main".to_string()),
            dirty_count: Some(0),
            dirty_summary: Vec::new(),
            error: None,
        },
    };
    let mut sample = event("resource_sample", "sample", false);
    sample.details =
        serde_json::json!({"captured_at": "2026-06-01T02:00:00Z", "memory_used_percent": 90.0});
    let card = build_progress_card_from_parts(&m, &[sample], Some(&preflight), &[], at(4, 0));
    assert!(
        card.resources_summary.starts_with("RAM 90%"),
        "{}",
        card.resources_summary
    );
    assert_eq!(card.usage_risk, "low");
    assert_eq!(card.usage_projection, "projected 40% to 55%");

    // A malformed sample falls back to the preflight snapshot.
    let mut bad = event("resource_sample", "sample", false);
    bad.details =
        serde_json::json!({"captured_at": "2026-06-01T02:00:00Z", "memory_used_percent": "lots"});
    let card = build_progress_card_from_parts(&m, &[bad], Some(&preflight), &[], at(4, 0));
    assert!(
        card.resources_summary.starts_with("RAM 10%"),
        "{}",
        card.resources_summary
    );
}

#[test]
fn progress_card_active_task_prefers_newest_active_or_blocked() {
    let m = manifest();
    let cards = vec![
        card("1", "completed"),
        card("2", "blocked"),
        card("3", "completed"),
    ];
    let progress = build_progress_card_from_parts(&m, &[], None, &cards, at(4, 0));
    assert_eq!(progress.active_task_title.as_deref(), Some("Task 2"));
    assert_eq!(progress.task_summary.total, 3);

    // With nothing active, the latest card title is the fallback.
    let cards = vec![card("1", "completed"), card("2", "deferred")];
    let progress = build_progress_card_from_parts(&m, &[], None, &cards, at(4, 0));
    assert_eq!(progress.active_task_title.as_deref(), Some("Task 2"));
}

#[test]
fn status_markdown_reports_remaining_and_overdue() {
    let m = manifest();
    let summary = summarize_task_cards_slice(&[card("1", "completed"), card("2", "active")]);
    let md = format_status_markdown_from_summary(&m, &summary, at(6, 0));
    assert!(md.contains("Overnight run `run-1`"), "{md}");
    assert!(md.contains("Target wake time in 2h."), "{md}");
    assert!(md.contains("**1 complete**, **1 active**"), "{md}");

    let md = format_status_markdown_from_summary(&m, &summary, at(10, 30));
    assert!(md.contains("Target wake time passed 2h 30m ago."), "{md}");
}

#[test]
fn log_markdown_tails_events_and_handles_empty() {
    let m = manifest();
    let events = vec![
        event("run_started", "one", true),
        event("heartbeat", "two", false),
        event("run_completed", "three", true),
    ];
    let md = format_log_markdown_from_events(&m, &events, 2);
    assert!(!md.contains("one"), "{md}");
    assert!(md.contains("**heartbeat**: two"), "{md}");
    assert!(md.contains("Full log: `/runs/run-1/log.md`"), "{md}");

    let md = format_log_markdown_from_events(&m, &[], 10);
    assert!(md.contains("No events recorded yet."), "{md}");

    // A zero cap shows no events but keeps header/footer.
    let md = format_log_markdown_from_events(&m, &events, 0);
    assert!(!md.contains("three"), "{md}");
    assert!(md.contains("Overnight log `run-1`"), "{md}");
}

#[test]
fn prompt_event_summary_classifies_each_poke() {
    assert_eq!(
        prompt_event_summary("You are the Overnight Coordinator for run x"),
        "Sending initial overnight coordinator mission"
    );
    assert_eq!(
        prompt_event_summary("Handoff-ready reminder: soon"),
        "Sending handoff-ready poke"
    );
    assert_eq!(
        prompt_event_summary("Target wake/report time reached."),
        "Sending morning report poke"
    );
    assert_eq!(
        prompt_event_summary("Post-wake continuation: go"),
        "Sending post-wake continuation poke"
    );
    assert_eq!(
        prompt_event_summary("Final overnight wrap-up: stop"),
        "Sending final wrap-up poke"
    );
    assert_eq!(
        prompt_event_summary("anything else"),
        "Sending continuation poke"
    );
    // The builders' own output round-trips through the classifier.
    let m = manifest();
    assert_eq!(
        prompt_event_summary(&build_handoff_ready_prompt(&m)),
        "Sending handoff-ready poke"
    );
    assert_eq!(
        prompt_event_summary(&build_morning_report_prompt(&m)),
        "Sending morning report poke"
    );
    assert_eq!(
        prompt_event_summary(&build_final_wrapup_prompt(&m)),
        "Sending final wrap-up poke"
    );
}

#[test]
fn prompts_embed_mission_paths_and_defaults() {
    let mut m = manifest();
    let visible = build_visible_current_session_prompt(&m);
    assert!(visible.contains("fix the parser"), "{visible}");
    assert!(visible.contains("/runs/run-1/manifest.json"), "{visible}");
    assert!(visible.contains("task-card-schema.md"), "{visible}");

    m.mission = None;
    let visible = build_visible_current_session_prompt(&m);
    assert!(
        visible.contains("highest-value work"),
        "default mission used: {visible}"
    );

    // Continuation prompt clamps remaining time at zero once past target
    // (manifest target is in the past relative to the real clock).
    let continuation = build_continuation_prompt(&m);
    assert!(
        continuation.contains("about 0m remaining"),
        "{continuation}"
    );
    assert!(
        continuation.contains("/runs/run-1/notes.md"),
        "{continuation}"
    );

    let post_wake = build_post_wake_continuation_prompt(&m);
    assert!(
        post_wake.contains("2026-06-01T09:00:00+00:00"),
        "{post_wake}"
    );
}

#[test]
fn preflight_summary_formats_projection_presence() {
    let mut preflight = OvernightPreflight {
        captured_at: at(0, 0),
        usage: UsageProjection {
            captured_at: at(0, 0),
            risk: "medium".to_string(),
            confidence: "low".to_string(),
            projected_delta_min_percent: None,
            projected_delta_max_percent: None,
            projected_end_min_percent: Some(70.0),
            projected_end_max_percent: Some(85.0),
            providers: Vec::new(),
            notes: Vec::new(),
        },
        resources: ResourceSnapshot::default(),
        git: GitSnapshot {
            captured_at: at(0, 0),
            branch: Some("main".to_string()),
            dirty_count: Some(2),
            dirty_summary: Vec::new(),
            error: None,
        },
    };
    let summary = preflight_summary(&preflight);
    assert!(
        summary.contains("Usage risk: medium (confidence: low)"),
        "{summary}"
    );
    assert!(summary.contains("Projected end: 70% to 85%"), "{summary}");
    assert!(
        summary.contains("Git: main with 2 dirty files"),
        "{summary}"
    );

    // Half a projection is reported as unknown, not half-formatted.
    preflight.usage.projected_end_max_percent = None;
    assert!(preflight_summary(&preflight).contains("Projected end: unknown"));
}

#[test]
fn review_html_escapes_manifest_fields_and_counts_tasks() {
    let mut m = manifest();
    m.run_id = "run-<1>".to_string();
    m.mission = Some("<b>bold mission</b>".to_string());
    let cards = vec![card("1", "completed"), card("2", "active")];
    let html = build_review_html(
        &m,
        &[event("run_started", "go", true)],
        "notes <here>",
        "pre",
        &cards,
    );
    assert!(html.contains("run-&lt;1&gt;"), "{html}");
    assert!(!html.contains("<b>bold mission</b>"));
    assert!(html.contains("&lt;b&gt;bold mission&lt;/b&gt;"));
    assert!(html.contains("notes &lt;here&gt;"));
    assert!(html.contains("1/2 complete"), "{html}");
    assert!(html.contains("provider-a"), "{html}");

    // Missing mission/working dir fall back to explanatory defaults.
    m.mission = None;
    m.working_dir = None;
    let html = build_review_html(&m, &[], "", "", &[]);
    assert!(html.contains("highest-value verified work"), "{html}");
    assert!(html.contains("unknown"), "{html}");
}
