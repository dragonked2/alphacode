use super::*;
use tempfile::TempDir;

struct EnvGuard {
    key: &'static str,
    previous: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn set(key: &'static str, value: &Path) -> Self {
        let previous = std::env::var_os(key);
        crate::alphacode_core::env::set_var(key, value.as_os_str());
        Self { key, previous }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.previous {
            Some(value) => crate::alphacode_core::env::set_var(self.key, value),
            None => crate::alphacode_core::env::remove_var(self.key),
        }
    }
}

#[test]
fn humanize_time_ago_buckets_and_labels_actor() {
    use chrono::TimeZone;
    let now = Utc.with_ymd_and_hms(2026, 5, 30, 12, 0, 0).unwrap();
    assert!(humanize_time_ago(now - Duration::seconds(10), now).starts_with("just now"));
    assert!(humanize_time_ago(now - Duration::minutes(1), now).starts_with("1 minute ago"));
    assert!(humanize_time_ago(now - Duration::minutes(5), now).starts_with("5 minutes ago"));
    assert!(humanize_time_ago(now - Duration::hours(1), now).starts_with("1 hour ago"));
    assert!(humanize_time_ago(now - Duration::days(1), now).starts_with("1 day ago"));
    assert!(humanize_time_ago(now - Duration::days(3), now).starts_with("3 days ago"));
    assert!(humanize_time_ago(now - Duration::days(60), now).starts_with("2 months ago"));
    assert!(humanize_time_ago(now - Duration::days(400), now).starts_with("1 year ago"));
    // Absolute date is always appended.
    assert!(humanize_time_ago(now - Duration::days(3), now).contains("(2026-05-27)"));
    // Future timestamps don't go negative.
    assert!(humanize_time_ago(now + Duration::hours(1), now).starts_with("just now"));

    // Actor classification is evidence-based on the build flag/version.
    assert_eq!(
        coverage_actor_label(false, "v0.16.0"),
        "user (release build)"
    );
    assert_eq!(
        coverage_actor_label(true, "v0.16.0"),
        "developer (dev build)"
    );
    assert_eq!(
        coverage_actor_label(false, "v0.14.32-dev (f7149a4)"),
        "developer (dev build)"
    );
    assert_eq!(
        coverage_actor_label(false, "8d932fbd-dirty"),
        "developer (dev build)"
    );
}

#[test]
fn live_verification_ledger_writes_events_and_coverage_without_secret() {
    let temp = TempDir::new().expect("temp dir");
    let events_path = temp.path().join("events.jsonl");
    let coverage_path = temp.path().join("coverage.json");
    let _events = EnvGuard::set(LEDGER_ENV, &events_path);
    let _coverage = EnvGuard::set(COVERAGE_ENV, &coverage_path);
    let secret = "sk-live-secret-that-must-not-appear";

    let event = LiveVerificationEvent::new(
        "live_test",
        "opencode",
        "OpenCode Zen",
        LiveVerificationAuth::from_secret("test env", Some("OPENCODE_API_KEY"), secret),
        LiveVerificationResult::Passed,
    )
    .with_model("kimi-k2.6")
    .with_capabilities([
        checkpoints::MODEL_CATALOG_LIVE_ENDPOINT,
        checkpoints::TOOL_CALL_PARSE,
    ])
    .with_expected_checkpoints([
        checkpoints::MODEL_CATALOG_LIVE_ENDPOINT,
        checkpoints::TOOL_CALL_PARSE,
        checkpoints::STREAMING_CHAT_COMPLETION,
    ])
    .with_stage(
        LiveVerificationStage::passed(checkpoints::MODEL_CATALOG_LIVE_ENDPOINT)
            .with_evidence("authorization", Value::String(format!("Bearer {secret}"))),
    )
    .with_not_run_for_missing_expected_checkpoints("not part of this unit test");

    let paths = append_event(&event).expect("append event");
    assert_eq!(paths.events, events_path);
    assert_eq!(paths.coverage, coverage_path);

    let raw_events = std::fs::read_to_string(&paths.events).expect("events raw");
    assert!(!raw_events.contains(secret));
    assert!(raw_events.contains("[REDACTED_SECRET]"));
    assert!(raw_events.contains("sha256:"));

    let raw_coverage = std::fs::read_to_string(&paths.coverage).expect("coverage raw");
    assert!(!raw_coverage.contains(secret));
    assert!(
        raw_coverage.contains("opencode::kimi-k2.6::model_catalog_live_endpoint+tool_call_parse")
    );
    assert!(raw_coverage.contains("readiness_gaps"));
    assert!(raw_coverage.contains("streaming_chat_completion"));
    assert!(raw_coverage.contains("checkpoint_taxonomy"));
    assert!(raw_coverage.contains("Auth UX key entry"));
}

#[test]
fn end_to_end_checkpoint_taxonomy_covers_user_ready_ladder() {
    let ids = end_to_end_checkpoint_ids().collect::<Vec<_>>();
    let unique = ids
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(ids.len(), unique.len(), "checkpoint ids must be unique");
    for required in [
        checkpoints::AUTH_UX_KEY_ENTRY,
        checkpoints::AUTH_CREDENTIAL_LOADED,
        checkpoints::MODEL_CATALOG_LIVE_ENDPOINT,
        checkpoints::CATALOG_HOT_RELOAD_CURRENT_SESSION,
        checkpoints::PICKER_LIVE_MODELS,
        checkpoints::PICKER_FALLBACK_LABELING,
        checkpoints::MODEL_SWITCH_ROUTE,
        checkpoints::STREAMING_CHAT_COMPLETION,
        checkpoints::TOOL_CALL_PARSE,
        checkpoints::TOOL_EXECUTION_LOOP,
        checkpoints::TOOL_RESULT_FOLLOWUP,
        checkpoints::REAL_ALPHACODE_TOOL_SMOKE,
        checkpoints::REASONING_CAPABILITY,
        checkpoints::RESTART_PERSISTENCE,
        checkpoints::NEGATIVE_ERROR_UX,
        checkpoints::MODEL_CAPABILITY_MATRIX,
        checkpoints::COST_QUOTA_SAFETY,
    ] {
        assert!(unique.contains(required), "missing checkpoint {required}");
    }
    assert!(
        end_to_end_checkpoint_definitions()
            .iter()
            .any(|checkpoint| checkpoint.spends_balance),
        "taxonomy should identify balance-spending checkpoints"
    );

    // The reasoning_capability checkpoint is observe-only: it records what
    // the model exposed (streamed/opaque/none) but a provider that hides its
    // reasoning is still fully user-ready, so it must never gate readiness or
    // strict coverage.
    let reasoning = end_to_end_checkpoint_definitions()
        .iter()
        .find(|checkpoint| checkpoint.id == checkpoints::REASONING_CAPABILITY)
        .expect("reasoning_capability checkpoint must exist in the taxonomy");
    assert!(
        !reasoning.required_for_user_ready,
        "reasoning_capability must not be required for user-readiness"
    );
    assert!(
        !STRICT_PROVIDER_MODEL_COVERAGE_CHECKPOINTS.contains(&checkpoints::REASONING_CAPABILITY),
        "reasoning_capability must not be a strict-required checkpoint"
    );
}

#[test]
fn readiness_gaps_track_expected_checkpoints_not_yet_exercised() {
    let event = LiveVerificationEvent::new(
        "partial_live_test",
        "opencode",
        "OpenCode Zen",
        LiveVerificationAuth::non_secret("test", Some("OPENCODE_API_KEY")),
        LiveVerificationResult::Passed,
    )
    .with_expected_checkpoints([
        checkpoints::AUTH_CREDENTIAL_LOADED,
        checkpoints::STREAMING_CHAT_COMPLETION,
    ])
    .with_stage(LiveVerificationStage::passed(
        checkpoints::AUTH_CREDENTIAL_LOADED,
    ));

    assert_eq!(
        event.readiness_gaps(),
        vec![checkpoints::STREAMING_CHAT_COMPLETION.to_string()]
    );
    assert!(!event.user_ready());

    let complete = event.clone().with_stage(LiveVerificationStage::passed(
        checkpoints::STREAMING_CHAT_COMPLETION,
    ));
    assert!(complete.readiness_gaps().is_empty());
    assert!(complete.user_ready());
}

#[test]
fn auth_fingerprint_is_stable_and_non_reversible() {
    let a = fingerprint_secret("secret-value");
    let b = fingerprint_secret("secret-value");
    let c = fingerprint_secret("different-secret");
    assert_eq!(a, b);
    assert_ne!(a, c);
    assert!(!a.unwrap().contains("secret-value"));
    assert_eq!(fingerprint_secret("   "), None);
}

fn coverage_entry(
    provider_id: &str,
    provider_label: &str,
    model: Option<&str>,
    checkpoint_statuses: BTreeMap<String, LiveVerificationStageStatus>,
) -> LiveVerificationCoverageEntry {
    LiveVerificationCoverageEntry {
        event_id: format!("event-{provider_id}-{}", model.unwrap_or("star")),
        recorded_at: Utc::now(),
        test_name: "coverage-unit".to_string(),
        provider_id: provider_id.to_string(),
        provider_label: provider_label.to_string(),
        model: model.map(ToString::to_string),
        capabilities: vec!["unit".to_string()],
        expected_checkpoints: checkpoint_statuses.keys().cloned().collect(),
        result: LiveVerificationResult::Passed,
        retest_after: Utc::now() + Duration::days(1),
        alphacode_version: "test".to_string(),
        alphacode_git_hash: "test".to_string(),
        alphacode_git_dirty: false,
        user_ready: false,
        readiness_gaps: Vec::new(),
        checkpoint_statuses,
        stage_statuses: Vec::new(),
        spend: None,
    }
}

fn strict_statuses(
    overrides: &[(&'static str, LiveVerificationStageStatus)],
) -> BTreeMap<String, LiveVerificationStageStatus> {
    let mut statuses = STRICT_PROVIDER_MODEL_COVERAGE_CHECKPOINTS
        .iter()
        .map(|checkpoint| {
            (
                (*checkpoint).to_string(),
                LiveVerificationStageStatus::Passed,
            )
        })
        .collect::<BTreeMap<_, _>>();
    for (checkpoint, status) in overrides {
        statuses.insert((*checkpoint).to_string(), *status);
    }
    statuses
}

#[test]
fn strict_live_provider_model_coverage_counts_only_exact_pairs_with_all_required_passed() {
    let mut latest = BTreeMap::new();
    let mut missing_tool_result = strict_statuses(&[]);
    missing_tool_result.remove(checkpoints::TOOL_RESULT_FOLLOWUP);
    latest.insert(
        "opencode-zen::model-a::partial".to_string(),
        coverage_entry("opencode", "OpenCode", Some("model-a"), missing_tool_result),
    );
    latest.insert(
        "opencode::model-a::tool-followup".to_string(),
        coverage_entry(
            "opencode-zen",
            "OpenCode Zen",
            Some("model-a"),
            BTreeMap::from([(
                checkpoints::TOOL_RESULT_FOLLOWUP.to_string(),
                LiveVerificationStageStatus::Passed,
            )]),
        ),
    );
    latest.insert(
        "opencode::model-b::failed-stream".to_string(),
        coverage_entry(
            "opencode",
            "OpenCode",
            Some("model-b"),
            strict_statuses(&[(
                checkpoints::STREAMING_CHAT_COMPLETION,
                LiveVerificationStageStatus::Failed,
            )]),
        ),
    );
    latest.insert(
        "opencode::*::catalog".to_string(),
        coverage_entry("opencode", "OpenCode", None, strict_statuses(&[])),
    );
    let coverage = LiveVerificationCoverage {
        schema_version: SCHEMA_VERSION,
        updated_at: Utc::now(),
        checkpoint_taxonomy_version: CHECKPOINT_TAXONOMY_VERSION,
        checkpoint_taxonomy: checkpoint_catalog_metadata(),
        latest,
    };

    let summary = strict_live_provider_model_coverage_summary(&coverage, "unit");
    assert_eq!(summary.total_provider_model_pairs, 2);
    assert_eq!(summary.covered_provider_model_pairs, 1);
    assert_eq!(summary.coverage_percent, 50.0);
    assert_eq!(summary.covered_pairs[0].provider_id, "opencode");
    assert_eq!(summary.covered_pairs[0].model, "model-a");
    assert_eq!(
        summary.covered_pairs[0].source_provider_ids,
        vec!["opencode".to_string(), "opencode-zen".to_string()]
    );
    assert_eq!(summary.uncovered_pairs[0].model, "model-b");
    assert_eq!(
        summary.uncovered_pairs[0]
            .non_passing_checkpoints
            .get(checkpoints::STREAMING_CHAT_COMPLETION),
        Some(&LiveVerificationStageStatus::Failed)
    );
    assert_eq!(summary.provider_only_entries, vec!["opencode::*::catalog"]);
    assert!(
        !summary
            .known_provider_ids_without_live_model_coverage
            .contains(&"opencode".to_string()),
        "observed providers should not be reported as having no live model evidence"
    );
}

#[test]
fn strict_coverage_keeps_passing_run_when_newer_run_skips_same_checkpoints() {
    // Regression: a full-tier doctor run records the strict checkpoints as
    // Passed; a later lighter-tier re-run records the *same* checkpoint ids
    // but with the API-dependent stages Skipped. The newer run must not
    // evict the older passing evidence during dedup, or the pair silently
    // drops out of READY even though it genuinely passed everything.
    let mut passing = coverage_entry(
        "anthropic-api",
        "Anthropic API",
        Some("claude-opus-4-8"),
        strict_statuses(&[]),
    );
    passing.recorded_at = Utc::now() - Duration::hours(2);

    // Newer run: identical checkpoint id set, but API stages skipped.
    let mut skipped = coverage_entry(
        "anthropic-api",
        "Anthropic API",
        Some("claude-opus-4-8"),
        strict_statuses(&[
            (
                checkpoints::NON_STREAMING_CHAT_COMPLETION,
                LiveVerificationStageStatus::Skipped,
            ),
            (
                checkpoints::STREAMING_CHAT_COMPLETION,
                LiveVerificationStageStatus::Skipped,
            ),
            (
                checkpoints::TOOL_CALL_PARSE,
                LiveVerificationStageStatus::Skipped,
            ),
            (
                checkpoints::TOOL_EXECUTION_LOOP,
                LiveVerificationStageStatus::Skipped,
            ),
            (
                checkpoints::TOOL_RESULT_FOLLOWUP,
                LiveVerificationStageStatus::Skipped,
            ),
            (
                checkpoints::REAL_ALPHACODE_TOOL_SMOKE,
                LiveVerificationStageStatus::Skipped,
            ),
        ]),
    );
    skipped.recorded_at = Utc::now();

    let mut latest = BTreeMap::new();
    latest.insert(
        "anthropic-api::claude-opus-4-8::passing".to_string(),
        passing,
    );
    latest.insert(
        "anthropic-api::claude-opus-4-8::skipped".to_string(),
        skipped,
    );
    let coverage = LiveVerificationCoverage {
        schema_version: SCHEMA_VERSION,
        updated_at: Utc::now(),
        checkpoint_taxonomy_version: CHECKPOINT_TAXONOMY_VERSION,
        checkpoint_taxonomy: checkpoint_catalog_metadata(),
        latest,
    };

    let summary = strict_live_provider_model_coverage_summary(&coverage, "unit");
    assert_eq!(
        summary.covered_provider_model_pairs, 1,
        "the passing full-tier run must still promote the pair to READY"
    );
    assert_eq!(summary.covered_pairs[0].provider_id, "anthropic-api");
    assert_eq!(summary.covered_pairs[0].model, "claude-opus-4-8");

    // And the monitoring roster reflects it as READY with the OAuth/API-key
    // auth method recorded (anthropic-api is the direct API-key path).
    let entry = summary
        .provider_roster
        .iter()
        .find(|e| e.provider_id == "anthropic-api")
        .expect("anthropic-api should appear in the provider roster");
    assert_eq!(entry.status, "READY");
    assert_eq!(entry.auth_method, "API key");

    // The native OAuth Claude provider is labeled distinctly from the API one.
    let claude = summary
        .provider_roster
        .iter()
        .find(|e| e.provider_id == "claude")
        .expect("claude should appear in the provider roster");
    assert_eq!(claude.auth_method, "OAuth");
}

#[test]
fn strict_live_provider_model_coverage_report_names_required_e2e_checkpoints() {
    let coverage = LiveVerificationCoverage {
        schema_version: SCHEMA_VERSION,
        updated_at: Utc::now(),
        checkpoint_taxonomy_version: CHECKPOINT_TAXONOMY_VERSION,
        checkpoint_taxonomy: checkpoint_catalog_metadata(),
        latest: BTreeMap::new(),
    };

    let summary = strict_live_provider_model_coverage_summary(&coverage, "unit");
    let report = format_strict_live_provider_model_coverage_summary(&summary, 10);
    assert!(report.contains("0/0 provider+model pairs"));
    // The report names every required stage in the pipeline legend.
    for label in [
        "live catalog",
        "picker shows model",
        "model switch",
        "streaming reply",
        "tool-call parse",
        "tool execution",
        "tool-result followup",
        "real tool smoke",
    ] {
        assert!(report.contains(label), "report missing stage `{label}`");
    }
}

#[test]
fn issue_driven_live_provider_targets_report_covered_partial_and_missing_evidence() {
    let mut latest = BTreeMap::new();
    latest.insert(
        "xiaomi-mimo::mimo-v2.5::strict".to_string(),
        coverage_entry(
            "xiaomi-mimo",
            "Xiaomi MiMo",
            Some("mimo-v2.5"),
            strict_statuses(&[]),
        ),
    );
    latest.insert(
        "gemini::gemini-2.5-pro::partial".to_string(),
        coverage_entry(
            "gemini",
            "Google Gemini",
            Some("gemini-2.5-pro"),
            BTreeMap::from([(
                checkpoints::NON_STREAMING_CHAT_COMPLETION.to_string(),
                LiveVerificationStageStatus::Passed,
            )]),
        ),
    );
    let coverage = LiveVerificationCoverage {
        schema_version: SCHEMA_VERSION,
        updated_at: Utc::now(),
        checkpoint_taxonomy_version: CHECKPOINT_TAXONOMY_VERSION,
        checkpoint_taxonomy: checkpoint_catalog_metadata(),
        latest,
    };

    let summary = strict_live_provider_model_coverage_summary(&coverage, "unit");
    let xiaomi = summary
        .issue_driven_targets
        .iter()
        .find(|target| target.provider_id == "xiaomi-mimo")
        .expect("xiaomi target should be tracked");
    assert_eq!(xiaomi.status, "strict_covered");
    assert_eq!(xiaomi.covered_models, vec!["mimo-v2.5"]);
    assert_eq!(xiaomi.issue_refs, vec!["#223"]);

    let gemini = summary
        .issue_driven_targets
        .iter()
        .find(|target| target.provider_id == "gemini")
        .expect("gemini target should be tracked");
    assert_eq!(gemini.status, "observed_missing_strict_checkpoints");
    assert_eq!(gemini.observed_models, vec!["gemini-2.5-pro"]);
    assert!(
        gemini
            .missing_checkpoints_by_model
            .get("gemini-2.5-pro")
            .is_some_and(
                |missing| missing.contains(&checkpoints::MODEL_CATALOG_LIVE_ENDPOINT.to_string())
            )
    );

    let nvidia = summary
        .issue_driven_targets
        .iter()
        .find(|target| target.provider_id == "nvidia-nim")
        .expect("nvidia target should be tracked");
    assert_eq!(nvidia.status, "no_model_specific_live_evidence");

    let report = format_strict_live_provider_model_coverage_summary(&summary, 10);
    assert!(report.contains("Issue-tracked targets"));
    assert!(report.contains("[#223] xiaomi-mimo / mimo-v2.5: READY"));
}

#[test]
fn coverage_summary_lists_one_line_per_pair_without_glyph_bars() {
    let mut latest = BTreeMap::new();
    latest.insert(
        "zai::glm-4.5::strict".to_string(),
        coverage_entry("zai", "Z.AI", Some("glm-4.5"), strict_statuses(&[])),
    );
    let mut stuck = strict_statuses(&[]);
    stuck.insert(
        checkpoints::STREAMING_CHAT_COMPLETION.to_string(),
        LiveVerificationStageStatus::Failed,
    );
    latest.insert(
        "nvidia-nim::gemma::partial".to_string(),
        coverage_entry("nvidia-nim", "NVIDIA NIM", Some("gemma-4-31b"), stuck),
    );
    let coverage = LiveVerificationCoverage {
        schema_version: SCHEMA_VERSION,
        updated_at: Utc::now(),
        checkpoint_taxonomy_version: CHECKPOINT_TAXONOMY_VERSION,
        checkpoint_taxonomy: checkpoint_catalog_metadata(),
        latest,
    };
    let summary = strict_live_provider_model_coverage_summary(&coverage, "unit");
    let report = format_strict_live_provider_model_coverage_summary(&summary, 0);

    // No glyph bars: the old `+++++` / `~`/`.` rendering is gone.
    assert!(
        !report.contains("+++++"),
        "glyph bar should be gone:\n{report}"
    );
    assert!(
        !report.contains("In each bar"),
        "glyph legend should be gone:\n{report}"
    );
    // One line per pair: READY pair, then the stuck pair as `N/11`.
    let ready_line = report
        .lines()
        .find(|l| l.contains("zai / glm-4.5"))
        .expect("missing READY pair line");
    assert!(ready_line.trim_start().starts_with("READY"), "{ready_line}");
    let stuck_line = report
        .lines()
        .find(|l| l.contains("nvidia-nim / gemma-4-31b"))
        .expect("missing stuck pair line");
    assert!(stuck_line.contains("/11"), "{stuck_line}");
    assert!(stuck_line.contains("failed at"), "{stuck_line}");
    // The provider-monitor legend explains the ready/seen fraction.
    assert!(report.contains("ready/seen pairs"), "{report}");
}

#[test]
fn coverage_line_classifier_assigns_expected_styles() {
    use CoverageLineStyle::{Dim, Fail, Pass, Plain, Title, Warn};
    let cases = [
        ("Live provider/model readiness", Title),
        ("=============================", Title),
        ("READY: 30/79 provider+model pairs (38%) passed", Title),
        ("The pipeline (11 stages, in order):", Title),
        ("  A pair is READY only after every stage passes.", Plain),
        ("  READY  zai / glm-4.5    last tested 1 hour ago", Pass),
        (
            "  6/11   opencode / glm-5    failed at `streaming reply`; run ...",
            Fail,
        ),
        (
            "  0/11   fpt / x    stuck before `live catalog`; run ...",
            Warn,
        ),
        (
            "  fpt                       1/3     2 not ready (best 11/11, some stages skipped)",
            Warn,
        ),
        (
            "  minimax                   0/1     1 not ready (best 5/11, failed at chat reply)",
            Fail,
        ),
        (
            "  cerebras             API key  READY               yes      yes   1/3",
            Pass,
        ),
        (
            "  gemini               OAuth    in progress         no       -     0/3",
            Warn,
        ),
        (
            "  302ai                API key  no key              yes      -     0/0",
            Warn,
        ),
        (
            "  openai-compatible    API key  untested            yes      yes   0/0",
            Dim,
        ),
        (
            "  bedrock              API key  needs native suite  no       -     0/0",
            Dim,
        ),
        ("  [#223] xiaomi-mimo / mimo-v2.5: READY", Pass),
        ("  [#234] opencode-go / kimi-k2.5: no evidence yet", Dim),
        ("  [#110] minimax / MiniMax-M2.7: seen, not yet READY", Warn),
        ("Ledger: /home/x/coverage.json", Dim),
        ("✓ Credential loaded - Passed", Pass),
        ("✗ streaming chat completion - Failed", Fail),
    ];
    for (line, expected) in cases {
        assert_eq!(
            classify_provider_test_coverage_line(line),
            expected,
            "line classified wrong: {line:?}"
        );
    }
}
