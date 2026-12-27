use super::model_catalog::{
    RemoteModelCatalogCache, remote_model_catalog_cache_is_fresh,
    remote_model_catalog_cache_origin, remote_model_catalog_snapshot_is_safe,
};
use super::model_picker::{
    ModelPickerPosition, model_picker_effort_matches_default, model_picker_route_is_current,
    model_picker_route_is_default, model_picker_route_is_recommended,
};
use super::{
    REMOTE_MODEL_CATALOG_CACHE_MAX_AGE_SECS, REMOTE_MODEL_CATALOG_CACHE_VERSION,
    REMOTE_MODEL_CATALOG_MAX_DETAIL_BYTES, filter_available_model_routes,
    filter_routes_by_provider_allowlist, key_char_eq_ignore_ascii_case,
    picker_is_runtime_model_picker, route_supports_reasoning_effort,
};
use crate::alphacode_tui::tui::{
    AgentModelTarget, App, InlineInteractiveState, PickerAction, PickerEntry, PickerKind,
    PickerOption,
};
use crossterm::event::KeyCode;

fn picker_entry(name: &str, provider: &str, usage_score: u32) -> PickerEntry {
    PickerEntry {
        name: name.to_string(),
        options: vec![picker_option(provider)],
        action: PickerAction::Model,
        selected_option: 0,
        is_current: false,
        is_default: false,
        is_favorite: false,
        recommended: false,
        recommendation_rank: usize::MAX,
        usage_score,
        old: false,
        created_date: None,
        effort: None,
    }
}

fn picker_option_with_method(provider: &str, api_method: &str) -> PickerOption {
    PickerOption {
        provider: provider.to_string(),
        api_method: api_method.to_string(),
        available: true,
        detail: String::new(),
        estimated_reference_cost_micros: None,
        ..PickerOption::default()
    }
}

fn picker_option(provider: &str) -> PickerOption {
    picker_option_with_method(provider, "test")
}

#[test]
fn model_refresh_preserves_selected_model_and_route_after_reordering() {
    let mut selected = picker_entry("model-b", "first", 0);
    selected.options.push(picker_option("second"));
    selected.selected_option = 1;
    let old = InlineInteractiveState {
        kind: PickerKind::Model,
        entries: vec![picker_entry("model-a", "first", 0), selected.clone()],
        filtered: vec![0, 1],
        selected: 1,
        column: 1,
        filter: "model".into(),
        last_scored_filter: String::new(),
        filter_score_at: None,
        preview: false,
    };
    let position = ModelPickerPosition::capture(&old).unwrap();
    selected.options.reverse();
    selected.selected_option = 1;
    let mut refreshed = InlineInteractiveState {
        kind: PickerKind::Model,
        entries: vec![selected, picker_entry("model-a", "first", 0)],
        filtered: vec![0, 1],
        selected: 0,
        column: 0,
        filter: String::new(),
        last_scored_filter: String::new(),
        filter_score_at: None,
        preview: false,
    };
    position.restore(&mut refreshed);
    let entry = &refreshed.entries[refreshed.filtered[refreshed.selected]];
    assert_eq!(entry.name, "model-b");
    assert_eq!(entry.active_option().unwrap().provider, "second");
    assert_eq!(refreshed.filter, "model");
}

#[test]
fn model_completion_handles_multibyte_names() {
    let mut picker = InlineInteractiveState {
        kind: PickerKind::Model,
        entries: vec![
            picker_entry("éclair-one", "provider", 0),
            picker_entry("éclair-two", "provider", 0),
        ],
        filtered: vec![0, 1],
        selected: 0,
        column: 0,
        filter: "é".into(),
        last_scored_filter: String::new(),
        filter_score_at: None,
        preview: false,
    };
    App::tab_complete_inline_interactive_filter(&mut picker);
    assert_eq!(picker.filter, "éclair-");
}

#[test]
fn model_search_finds_and_selects_a_nonactive_provider() {
    let mut entry = picker_entry("example-model", "Alpha", 0);
    entry.options.push(picker_option("Beta"));
    let mut picker = InlineInteractiveState {
        kind: PickerKind::Model,
        entries: vec![entry],
        filtered: vec![0],
        selected: 0,
        column: 0,
        filter: "example beta".into(),
        last_scored_filter: String::new(),
        filter_score_at: None,
        preview: false,
    };
    App::apply_inline_interactive_filter(&mut picker);
    assert_eq!(picker.filtered, vec![0]);
    assert_eq!(picker.entries[0].active_option().unwrap().provider, "Beta");
}

#[test]
fn model_picker_hotkey_char_matching_is_case_insensitive() {
    assert!(key_char_eq_ignore_ascii_case(KeyCode::Char('f'), 'f'));
    assert!(key_char_eq_ignore_ascii_case(KeyCode::Char('F'), 'f'));
    assert!(key_char_eq_ignore_ascii_case(KeyCode::Char('D'), 'd'));
    assert!(!key_char_eq_ignore_ascii_case(KeyCode::Char('x'), 'f'));
}

#[test]
fn runtime_model_picker_scope_excludes_agent_model_picker() {
    let runtime = InlineInteractiveState {
        kind: PickerKind::Model,
        filtered: vec![0],
        entries: vec![picker_entry("gpt-5.5", "OpenAI", 0)],
        selected: 0,
        column: 0,
        filter: String::new(),
        last_scored_filter: String::new(),
        filter_score_at: None,
        preview: false,
    };
    let mut agent_entry = picker_entry("Swarm / subagent", "gpt-5 default", 0);
    agent_entry.action = PickerAction::AgentTarget(AgentModelTarget::Swarm);
    let agent = InlineInteractiveState {
        kind: PickerKind::Model,
        filtered: vec![0],
        entries: vec![agent_entry],
        selected: 0,
        column: 0,
        filter: String::new(),
        last_scored_filter: String::new(),
        filter_score_at: None,
        preview: false,
    };

    assert!(picker_is_runtime_model_picker(&runtime));
    assert!(!picker_is_runtime_model_picker(&agent));
}

#[test]
fn model_picker_fuzzy_filter_prefers_previously_selected_route() {
    let mut picker = InlineInteractiveState {
        kind: PickerKind::Model,
        filtered: vec![0, 1],
        entries: vec![
            picker_entry("claude-opus-4.6", "Cursor", 0),
            picker_entry("claude-opus-4.5", "Anthropic", 150),
        ],
        selected: 0,
        column: 0,
        filter: "opus".to_string(),
        last_scored_filter: String::new(),
        filter_score_at: None,
        preview: false,
    };

    App::apply_inline_interactive_filter(&mut picker);

    assert_eq!(picker.filtered, vec![1, 0]);
}

#[test]
fn model_picker_fuzzy_filter_tolerates_common_typos() {
    let mut picker = InlineInteractiveState {
        kind: PickerKind::Model,
        filtered: vec![0, 1],
        entries: vec![
            picker_entry("gpt-5-codex", "OpenAI", 0),
            picker_entry("claude-opus-4.6", "Anthropic", 0),
        ],
        selected: 0,
        column: 0,
        filter: "codxe".to_string(),
        last_scored_filter: String::new(),
        filter_score_at: None,
        preview: false,
    };

    App::apply_inline_interactive_filter(&mut picker);

    assert_eq!(picker.filtered, vec![0]);
}

#[test]
fn model_picker_exact_name_outranks_longer_frequently_used_prefix() {
    let mut picker = InlineInteractiveState {
        kind: PickerKind::Model,
        filtered: vec![0, 1],
        entries: vec![
            picker_entry("gpt-5.5", "OpenAI", 150),
            picker_entry("gpt-5", "OpenAI", 0),
        ],
        selected: 0,
        column: 0,
        filter: "gpt-5".to_string(),
        last_scored_filter: String::new(),
        filter_score_at: None,
        preview: false,
    };

    App::apply_inline_interactive_filter(&mut picker);

    assert_eq!(picker.filtered, vec![1, 0]);
}

#[test]
fn model_picker_current_route_requires_matching_provider() {
    let openai_route = picker_option("OpenAI");
    let copilot_route = picker_option("Copilot");

    assert!(model_picker_route_is_current(
        "gpt-5.5",
        &openai_route,
        "gpt-5.5",
        "OpenAI",
    ));
    assert!(!model_picker_route_is_current(
        "gpt-5.5",
        &copilot_route,
        "gpt-5.5",
        "OpenAI",
    ));
}

#[test]
fn model_picker_current_route_allows_provider_aliases() {
    assert!(
        crate::alphacode_provider_core::model_route_provider_labels_match("Anthropic", "Claude")
    );
    assert!(
        crate::alphacode_provider_core::model_route_provider_labels_match("auto", "OpenRouter")
    );
    assert!(
        crate::alphacode_provider_core::model_route_provider_labels_match(
            "GitHub Copilot",
            "Copilot"
        )
    );
    assert!(
        crate::alphacode_provider_core::model_route_provider_labels_match("AWS Bedrock", "Bedrock")
    );
}

#[test]
fn model_picker_provider_match_does_not_use_substring_false_positives() {
    assert!(
        !crate::alphacode_provider_core::model_route_provider_labels_match(
            "OpenRouter/OpenAI",
            "OpenAI"
        )
    );
    assert!(
        !crate::alphacode_provider_core::model_route_provider_labels_match("OpenAI", "OpenRouter")
    );
}

#[test]
fn model_picker_default_route_requires_matching_provider_when_config_has_provider() {
    let openai_route = picker_option_with_method("OpenAI", "openai-oauth");
    let copilot_route = picker_option_with_method("Copilot", "copilot");

    assert!(model_picker_route_is_default(
        "gpt-5.5",
        &openai_route,
        Some("gpt-5.5"),
        Some("openai"),
    ));
    assert!(!model_picker_route_is_default(
        "gpt-5.5",
        &copilot_route,
        Some("gpt-5.5"),
        Some("openai"),
    ));
}

#[test]
fn model_picker_default_route_marks_anthropic_api_config_provider() {
    // Regression: config `default_provider = "anthropic-api"` is the
    // dual-auth spelling of the route keyed `anthropic-api-key`. The picker
    // must still mark the Anthropic API-key route as the default ★ even
    // though the two spellings normalize differently, and must NOT mark the
    // OAuth route for the same model.
    let api_route = picker_option_with_method("Anthropic", "anthropic-api-key");
    let oauth_route = picker_option_with_method("Anthropic", "claude-oauth");

    assert!(model_picker_route_is_default(
        "claude-opus-4-8",
        &api_route,
        Some("claude-opus-4-8"),
        Some("anthropic-api"),
    ));
    assert!(!model_picker_route_is_default(
        "claude-opus-4-8",
        &oauth_route,
        Some("claude-opus-4-8"),
        Some("anthropic-api"),
    ));

    // The equivalent `claude-api` spelling behaves identically.
    assert!(model_picker_route_is_default(
        "claude-opus-4-8",
        &api_route,
        Some("claude-opus-4-8"),
        Some("claude-api"),
    ));
}

#[test]
fn model_picker_effort_default_matches_only_stored_variant() {
    // Anthropic: stored effort selects exactly one variant.
    assert!(model_picker_effort_matches_default(
        Some("claude-oauth"),
        Some("high"),
        Some("high"),
        None,
    ));
    assert!(!model_picker_effort_matches_default(
        Some("claude-oauth"),
        Some("low"),
        Some("high"),
        None,
    ));
    // OpenAI uses its own stored effort.
    assert!(model_picker_effort_matches_default(
        Some("openai-oauth"),
        Some("medium"),
        None,
        Some("medium"),
    ));
    assert!(!model_picker_effort_matches_default(
        Some("openai-api"),
        Some("high"),
        None,
        Some("medium"),
    ));
    // No stored effort: every variant keeps the legacy default marker.
    assert!(model_picker_effort_matches_default(
        Some("claude-oauth"),
        Some("xhigh"),
        None,
        None,
    ));
    // Entries without an effort always match.
    assert!(model_picker_effort_matches_default(
        Some("claude-oauth"),
        None,
        Some("high"),
        None,
    ));
    // Unknown provider families ignore stored efforts.
    assert!(model_picker_effort_matches_default(
        Some("openrouter"),
        Some("high"),
        Some("low"),
        Some("low"),
    ));
}

#[test]
fn model_picker_default_route_honors_provider_prefixed_model_specs() {
    let openai_route = picker_option_with_method("OpenAI", "openai-oauth");
    let copilot_route = picker_option_with_method("Copilot", "copilot");

    assert!(model_picker_route_is_default(
        "gpt-5.5",
        &copilot_route,
        Some("copilot:gpt-5.5"),
        None,
    ));
    assert!(!model_picker_route_is_default(
        "gpt-5.5",
        &openai_route,
        Some("copilot:gpt-5.5"),
        None,
    ));
}

#[test]
fn model_picker_default_route_matches_openrouter_endpoint_specs() {
    let openrouter_openai_route = picker_option_with_method("OpenAI", "openrouter");

    assert!(model_picker_route_is_default(
        "gpt-5.5",
        &openrouter_openai_route,
        Some("openai/gpt-5.5@OpenAI"),
        Some("openrouter"),
    ));
    assert!(!model_picker_route_is_default(
        "gpt-5.5",
        &openrouter_openai_route,
        Some("anthropic/gpt-5.5@OpenAI"),
        Some("openrouter"),
    ));
}

#[test]
fn model_picker_recommended_route_is_provider_aware() {
    let openai_oauth_route = picker_option_with_method("OpenAI", "openai-oauth");
    let openai_api_key_route = picker_option_with_method("OpenAI", "openai-api-key");
    let copilot_route = picker_option_with_method("Copilot", "copilot");
    let claude_oauth_route = picker_option_with_method("Anthropic", "claude-oauth");
    let claude_openrouter_route = picker_option_with_method("Anthropic", "openrouter");
    let openrouter_auto_route = picker_option_with_method("auto", "openrouter");
    let openrouter_provider_route = picker_option_with_method("DeepSeek", "openrouter");
    let deepseek_direct_route = picker_option_with_method("DeepSeek", "openai-compatible:deepseek");
    let unavailable_openai_oauth_route = PickerOption {
        available: false,
        ..openai_oauth_route.clone()
    };

    assert!(model_picker_route_is_recommended(
        "gpt-5.5",
        &openai_oauth_route
    ));
    assert!(!model_picker_route_is_recommended(
        "gpt-5.5",
        &openai_api_key_route
    ));
    assert!(!model_picker_route_is_recommended(
        "gpt-5.5",
        &copilot_route
    ));
    assert!(!model_picker_route_is_recommended(
        "gpt-5.5",
        &unavailable_openai_oauth_route,
    ));

    // Current policy (see alphacode-provider-core): claude-opus-4-8 is the
    // recommended Anthropic flagship; older Opus and OpenRouter/Copilot
    // routes are not recommended.
    assert!(model_picker_route_is_recommended(
        "claude-opus-4-8",
        &claude_oauth_route,
    ));
    assert!(!model_picker_route_is_recommended(
        "claude-opus-4-7",
        &claude_oauth_route,
    ));
    assert!(!model_picker_route_is_recommended(
        "claude-opus-4-8",
        &claude_openrouter_route,
    ));
    assert!(!model_picker_route_is_recommended(
        "claude-opus-4-8",
        &copilot_route,
    ));

    // DeepSeek routes are no longer in the recommended set at all.
    assert!(!model_picker_route_is_recommended(
        "deepseek/deepseek-v4-pro",
        &openrouter_auto_route,
    ));
    assert!(!model_picker_route_is_recommended(
        "deepseek/deepseek-v4-pro",
        &deepseek_direct_route,
    ));
    assert!(!model_picker_route_is_recommended(
        "deepseek/deepseek-v4-pro",
        &openrouter_provider_route,
    ));
}

#[test]
fn remote_model_catalog_cache_keeps_flattened_legacy_schema() {
    let cache: RemoteModelCatalogCache = serde_json::from_value(serde_json::json!({
        "version": 1,
        "provider_name": "OpenAI",
        "provider_model": "gpt-5.5",
        "available_models": ["gpt-5.5"],
        "model_routes": [{
            "model": "gpt-5.5",
            "provider": "OpenAI",
            "api_method": "openai-oauth",
            "available": true,
            "detail": "OAuth"
        }],
        "observed_at_unix_secs": 123,
    }))
    .expect("legacy flattened remote cache should deserialize");

    assert_eq!(cache.snapshot.provider_name.as_deref(), Some("OpenAI"));
    assert_eq!(cache.snapshot.provider_model.as_deref(), Some("gpt-5.5"));
    assert_eq!(cache.snapshot.available_models, ["gpt-5.5"]);
    assert_eq!(cache.snapshot.model_routes.len(), 1);
    assert!(cache.origin.is_empty());
    assert_eq!(
        cache.snapshot.model_routes[0].api_method_kind(),
        crate::provider::ModelRouteApiMethod::OpenAIOAuth
    );

    let serialized = serde_json::to_value(&cache).expect("cache should serialize");
    assert_eq!(serialized["provider_name"], "OpenAI");
    assert!(serialized.get("snapshot").is_none());
}

#[test]
fn remote_model_catalog_cache_rejects_stale_and_future_timestamps() {
    let snapshot = crate::alphacode_provider_core::ModelCatalogSnapshot::new(
        Some("OpenAI".to_string()),
        Some("gpt-5.5".to_string()),
        vec!["gpt-5.5".to_string()],
        vec![model_route("gpt-5.5", "OpenAI", "openai-oauth")],
    );
    let now = REMOTE_MODEL_CATALOG_CACHE_MAX_AGE_SECS + 10_000;
    let mut cache = RemoteModelCatalogCache {
        version: REMOTE_MODEL_CATALOG_CACHE_VERSION,
        origin: remote_model_catalog_cache_origin(),
        snapshot,
        observed_at_unix_secs: now,
    };

    assert!(remote_model_catalog_cache_is_fresh(&cache, now));
    cache.observed_at_unix_secs = now - REMOTE_MODEL_CATALOG_CACHE_MAX_AGE_SECS - 1;
    assert!(!remote_model_catalog_cache_is_fresh(&cache, now));
    cache.observed_at_unix_secs = now + 5 * 60 + 1;
    assert!(!remote_model_catalog_cache_is_fresh(&cache, now));
}

#[test]
fn remote_model_catalog_cache_rejects_forged_or_oversized_routes() {
    let safe_snapshot = crate::alphacode_provider_core::ModelCatalogSnapshot::new(
        Some("AWS Bedrock".to_string()),
        Some("us.anthropic.claude-sonnet-4-6".to_string()),
        vec!["us.anthropic.claude-sonnet-4-6".to_string()],
        vec![model_route(
            "us.anthropic.claude-sonnet-4-6",
            "AWS Bedrock",
            "bedrock",
        )],
    );
    assert!(remote_model_catalog_snapshot_is_safe(&safe_snapshot));

    let mut forged = safe_snapshot.clone();
    forged.model_routes[0].api_method = "shell:steal-credentials".to_string();
    assert!(!remote_model_catalog_snapshot_is_safe(&forged));

    let mut control = safe_snapshot.clone();
    control.model_routes[0].provider = "AWS Bedrock\nOpenAI".to_string();
    assert!(!remote_model_catalog_snapshot_is_safe(&control));

    let mut oversized = safe_snapshot;
    oversized.model_routes[0].detail = "x".repeat(REMOTE_MODEL_CATALOG_MAX_DETAIL_BYTES + 1);
    assert!(!remote_model_catalog_snapshot_is_safe(&oversized));
}

fn model_route(model: &str, provider: &str, api_method: &str) -> crate::provider::ModelRoute {
    crate::provider::ModelRoute {
        model: model.to_string(),
        provider: provider.to_string(),
        api_method: api_method.to_string(),
        available: true,
        detail: String::new(),
        cheapness: None,
    }
}

#[test]
fn route_effort_support_covers_effort_capable_runtimes_only() {
    assert!(route_supports_reasoning_effort("claude-oauth"));
    assert!(route_supports_reasoning_effort("claude-api"));
    assert!(route_supports_reasoning_effort("openai-oauth"));
    assert!(route_supports_reasoning_effort("openai-api-key"));
    assert!(route_supports_reasoning_effort("openrouter"));
    assert!(route_supports_reasoning_effort(
        "openai-compatible:llamacpp"
    ));
    assert!(!route_supports_reasoning_effort("copilot"));
    assert!(!route_supports_reasoning_effort("bedrock"));
    assert!(!route_supports_reasoning_effort("https"));
    assert!(!route_supports_reasoning_effort("openai-compatible"));
    assert!(!route_supports_reasoning_effort("remote-catalog"));
    assert!(!route_supports_reasoning_effort("current"));
}

#[test]
fn model_picker_hides_unavailable_provider_routes() {
    let mut logged_out_openai = model_route("gpt-5.5", "OpenAI", "openai-oauth");
    logged_out_openai.available = false;
    logged_out_openai.detail = "no credentials".to_string();
    let mut logged_out_anthropic = model_route("claude-fable-5", "Anthropic", "claude-oauth");
    logged_out_anthropic.available = false;
    logged_out_anthropic.detail = "no credentials".to_string();

    let routes = filter_available_model_routes(vec![
        logged_out_openai,
        logged_out_anthropic,
        model_route("qwen3-coder", "llama.cpp", "openai-compatible:llamacpp"),
        model_route(
            "alphacloud/free",
            "AlphaCloud",
            "openai-compatible:alphacloud",
        ),
    ]);

    let providers: Vec<&str> = routes.iter().map(|route| route.provider.as_str()).collect();
    assert_eq!(providers, ["llama.cpp", "AlphaCloud"]);
    assert!(routes.iter().all(|route| route.available));
}

#[test]
fn model_picker_keeps_unavailable_local_catalog_loading_entry_visible() {
    let mut loading = model_route(
        "LM Studio models (loading)",
        "LM Studio",
        "openai-compatible:lmstudio",
    );
    loading.available = false;
    loading.detail = crate::alphacode_provider_core::LOCAL_MODEL_CATALOG_PENDING_DETAIL.to_string();

    let routes = filter_available_model_routes(vec![loading]);
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].provider, "LM Studio");
    assert!(
        !routes[0].available,
        "the placeholder must not be selectable"
    );
}

#[test]
fn provider_allowlist_filters_routes_by_label_method_and_profile() {
    let routes = vec![
        model_route("gpt-5.5", "OpenAI", "openai-oauth"),
        model_route("claude-fable-5", "Anthropic", "claude-oauth"),
        model_route("qwen3-coder", "llama.cpp", "openai-compatible:llamacpp"),
        model_route("deepseek/deepseek-v4-pro", "auto", "openrouter"),
    ];

    // Provider label match (normalized: case/dots/spaces insensitive).
    let filtered = filter_routes_by_provider_allowlist(
        routes.clone(),
        Some(&["Llama.CPP".to_string()]),
        "unrelated-current",
    );
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].model, "qwen3-coder");

    // Bare openai-compatible profile id match.
    let filtered = filter_routes_by_provider_allowlist(
        routes.clone(),
        Some(&["llamacpp".to_string()]),
        "unrelated-current",
    );
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].provider, "llama.cpp");

    // Api-method match plus alias-aware provider label match.
    let filtered = filter_routes_by_provider_allowlist(
        routes.clone(),
        Some(&["claude-oauth".to_string(), "openrouter".to_string()]),
        "unrelated-current",
    );
    let models: Vec<&str> = filtered.iter().map(|r| r.model.as_str()).collect();
    assert_eq!(models, ["claude-fable-5", "deepseek/deepseek-v4-pro"]);
}

#[test]
fn provider_allowlist_keeps_current_model_and_never_empties_picker() {
    let routes = vec![
        model_route("gpt-5.5", "OpenAI", "openai-oauth"),
        model_route("qwen3-coder", "llama.cpp", "openai-compatible:llamacpp"),
    ];

    // Current model's route survives even when its provider is filtered out.
    let filtered = filter_routes_by_provider_allowlist(
        routes.clone(),
        Some(&["llamacpp".to_string()]),
        "gpt-5.5",
    );
    let models: Vec<&str> = filtered.iter().map(|r| r.model.as_str()).collect();
    assert_eq!(models, ["gpt-5.5", "qwen3-coder"]);

    // A filter matching nothing falls back to the full list.
    let filtered = filter_routes_by_provider_allowlist(
        routes.clone(),
        Some(&["nonexistent".to_string()]),
        "unrelated-current",
    );
    assert_eq!(filtered.len(), routes.len());

    // None / empty / blank-entry allowlists are no-ops.
    assert_eq!(
        filter_routes_by_provider_allowlist(routes.clone(), None, "x").len(),
        2
    );
    assert_eq!(
        filter_routes_by_provider_allowlist(routes.clone(), Some(&[]), "x").len(),
        2
    );
    assert_eq!(
        filter_routes_by_provider_allowlist(routes, Some(&["  ".to_string()]), "x").len(),
        2
    );
}

fn picker_build_inputs(
    current_model: &str,
    current_provider: &str,
) -> super::model_picker::ModelPickerBuildInputs {
    super::model_picker::ModelPickerBuildInputs {
        is_remote: false,
        current_model: current_model.to_string(),
        current_provider: current_provider.to_string(),
        remote_provider_name: None,
        config_default_model: None,
        config_default_provider: None,
        config_anthropic_effort: None,
        config_openai_effort: None,
        current_effort: None,
        model_picker_providers: None,
        recent_auth_provider: None,
    }
}

#[test]
fn picker_entry_build_orders_current_first_then_name_and_drops_unavailable() {
    let mut unavailable = model_route("model-z", "Provider B", "test-method");
    unavailable.available = false;
    let routes = vec![
        model_route("model-b", "Provider B", "test-method"),
        model_route("model-a", "Provider A", "test-method"),
        unavailable,
        // Exact duplicate route: dedupe keeps one.
        model_route("model-a", "Provider A", "test-method"),
    ];
    let built = super::model_picker::build_model_picker_entries(
        &picker_build_inputs("model-b", "Provider B"),
        routes,
    );
    // A configured loopback profile in the ambient config may add its
    // pending row, so assert on the routes under test, not exact totals.
    let names: Vec<&str> = built
        .entries
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(
        names.first(),
        Some(&"model-b"),
        "current model first: {names:?}"
    );
    assert_eq!(names.iter().filter(|name| **name == "model-a").count(), 1);
    assert!(
        !names.contains(&"model-z"),
        "unavailable dropped: {names:?}"
    );
    assert!(built.entries[0].is_current);
    assert!(built.model_count >= 2);
    assert!(built.available_entries >= 2);
    assert!(built.per_provider.contains("provider_a:1"));
    assert!(built.per_provider.contains("provider_b:1"));
}

#[test]
fn picker_entry_build_with_no_routes_is_empty() {
    // Remote with no known current model: no fallback row is synthesized
    // and loopback pending rows do not apply, so empty stays empty
    // regardless of ambient config.
    let mut inputs = picker_build_inputs("unknown", "Provider A");
    inputs.is_remote = true;
    let built = super::model_picker::build_model_picker_entries(&inputs, Vec::new());
    assert!(built.entries.is_empty());
    assert!(built.routes.is_empty());
    assert_eq!(built.model_count, 0);
}

#[test]
fn picker_preferences_empty_stores_score_zero() {
    let usage = super::model_preferences::ModelPickerUsageStore::default();
    let favorites = super::model_preferences::ModelPickerFavoritesStore::default();
    let route = picker_option("Provider A");
    assert_eq!(
        super::model_preferences::model_picker_preferences(
            &usage, &favorites, "model-a", &route, None,
        ),
        (0, false)
    );
}

fn model_picker_with_filter(entries: Vec<PickerEntry>, filter: &str) -> InlineInteractiveState {
    let count = entries.len();
    InlineInteractiveState {
        kind: PickerKind::Model,
        entries,
        filtered: (0..count).collect(),
        selected: 0,
        column: 0,
        filter: filter.to_string(),
        last_scored_filter: String::new(),
        filter_score_at: None,
        preview: false,
    }
}

#[test]
fn model_picker_provider_token_scopes_to_that_provider_only() {
    // Regression: naming a provider fuzzy-matched a different provider's
    // method and listed its models. Scope is exact/prefix, never fuzzy.
    let mut picker = model_picker_with_filter(
        vec![picker_entry("vendor/model-flash", "auto", 0), {
            let mut entry = picker_entry("model-flash", "Provider A", 0);
            entry.options = vec![picker_option_with_method(
                "Provider A",
                "openai-compatible:provider-a",
            )];
            entry
        }],
        "provider-a flash",
    );
    // Give the generic catalog route a method that fuzzy-matches the
    // scoped provider name, as in the reported screenshot shape.
    picker.entries[0].options = vec![picker_option_with_method("auto", "provider-router")];
    App::apply_inline_interactive_filter(&mut picker);
    assert_eq!(picker.filtered, vec![1]);
    assert_eq!(
        picker.entries[1].active_option().unwrap().provider,
        "Provider A"
    );
}

#[test]
fn model_picker_concatenated_query_matches_segmented_model_id() {
    let mut picker = model_picker_with_filter(
        vec![
            picker_entry("vendor/model-v4-flash", "Provider B", 0),
            picker_entry("vendor/model-v4-pro", "Provider B", 0),
        ],
        "modelflash",
    );
    App::apply_inline_interactive_filter(&mut picker);
    assert_eq!(picker.filtered, vec![0]);
}

#[test]
fn model_picker_collapses_effort_variants_and_hides_batch() {
    let effort_entry = |effort: &str| {
        let mut entry = picker_entry(&format!("model-flash ({effort})"), "Provider A", 0);
        entry.effort = Some(effort.to_string());
        entry
    };
    let mut picker = model_picker_with_filter(
        vec![
            effort_entry("low"),
            effort_entry("high"),
            effort_entry("xhigh"),
            picker_entry("model-flash:batch", "Provider A", 0),
        ],
        "flash",
    );
    App::apply_inline_interactive_filter(&mut picker);
    assert_eq!(picker.filtered.len(), 1);
    assert_eq!(
        picker.entries[picker.filtered[0]].effort.as_deref(),
        Some("high")
    );

    // An effort token selects that variant explicitly.
    let mut picker =
        model_picker_with_filter(vec![effort_entry("low"), effort_entry("high")], "flash low");
    App::apply_inline_interactive_filter(&mut picker);
    assert_eq!(picker.filtered.len(), 1);
    assert_eq!(
        picker.entries[picker.filtered[0]].effort.as_deref(),
        Some("low")
    );
}

#[test]
fn model_picker_configured_provider_route_ranks_first() {
    let mut configured = picker_entry("model-flash", "Provider A", 0);
    configured.options = vec![picker_option_with_method(
        "Provider A",
        "openai-compatible:provider-a",
    )];
    let mut picker = model_picker_with_filter(
        vec![picker_entry("model-flash", "auto", 0), configured],
        "flash",
    );
    picker.entries[0].options = vec![picker_option_with_method("auto", "provider-router")];
    App::apply_inline_interactive_filter(&mut picker);
    assert_eq!(picker.filtered.first(), Some(&1));
}

#[test]
fn picker_entry_build_keeps_configured_inactive_provider_visible_and_pinned() {
    // Regression: while another provider was active, a configured
    // provider's model disappeared from /model. It must stay visible in
    // the unfiltered list, pinned above the generic catalog, searchable
    // by provider+model, with only the active row marked current.
    let routes = vec![
        model_route("vendor/model-flash", "auto", "provider-router"),
        model_route("model-flash", "Provider A", "openai-compatible:provider-a"),
        model_route("model-pro", "Provider B", "openai-compatible:provider-b"),
        // Same model id on the inactive provider must not steal current.
        model_route("model-pro", "Provider A", "openai-compatible:provider-a"),
    ];
    let built = super::model_picker::build_model_picker_entries(
        &picker_build_inputs("model-pro", "Provider B"),
        routes,
    );
    let rows: Vec<(&str, &str, bool)> = built
        .entries
        .iter()
        .filter(|entry| {
            // Effort variants collapse to the `high` representative.
            entry
                .effort
                .as_deref()
                .is_none_or(|effort| effort == "high")
                && matches!(
                    super::model_entry_base_name(entry).as_str(),
                    "vendor/model-flash" | "model-flash" | "model-pro"
                )
        })
        .map(|entry| {
            (
                // Leak-free base name for comparison: strip effort suffix.
                entry
                    .name
                    .rsplit_once(" (")
                    .map(|(base, _)| base)
                    .unwrap_or(entry.name.as_str()),
                entry.active_option().unwrap().provider.as_str(),
                entry.is_current,
            )
        })
        .collect();
    assert_eq!(
        rows.first(),
        Some(&("model-pro", "Provider B", true)),
        "{rows:?}"
    );
    assert!(
        rows.contains(&("model-flash", "Provider A", false)),
        "inactive configured provider visible: {rows:?}"
    );
    assert_eq!(
        rows.last(),
        Some(&("vendor/model-flash", "auto", false)),
        "generic catalog after configured: {rows:?}"
    );
    assert_eq!(rows.iter().filter(|row| row.2).count(), 1, "{rows:?}");

    // Searchable by provider+model while Provider B is active.
    let mut picker = model_picker_with_filter(built.entries, "provider-a flash");
    App::apply_inline_interactive_filter(&mut picker);
    assert_eq!(picker.filtered.len(), 1);
    assert_eq!(
        picker.entries[picker.filtered[0]]
            .active_option()
            .unwrap()
            .provider,
        "Provider A"
    );
}
