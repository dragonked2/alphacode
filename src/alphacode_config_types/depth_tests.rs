//! Depth tests for config parsing: TOML/JSON tables, defaults, unknown keys,
//! type-coercion failures, boundary numbers, and enum parse/serde contracts.
//!
//! These complement the lenient-enum regression tests in `serde_lenient.rs`
//! and the display defaults tests; they deliberately avoid re-asserting those
//! cases and instead pin the behaviour of the wider config surface, including
//! the top-level `Config` aggregate reached through its public API.

use super::keybindings::is_bound_value;
use super::*;
use crate::alphacode_base::config::{Config, PermissionsConfig, ToolConfig};

fn toml<T: serde::de::DeserializeOwned>(text: &str) -> T {
    toml::from_str(text).expect("config fragment should parse")
}

fn json<T: serde::de::DeserializeOwned>(text: &str) -> T {
    serde_json::from_str(text).expect("config fragment should parse")
}

// ---------------------------------------------------------------------------
// Enum parse tables
// ---------------------------------------------------------------------------

#[test]
fn compaction_mode_parse_table() {
    for (input, expected) in [
        ("reactive", CompactionMode::Reactive),
        ("  PROACTIVE ", CompactionMode::Proactive),
        ("Semantic", CompactionMode::Semantic),
    ] {
        assert_eq!(
            CompactionMode::parse(input),
            Some(expected.clone()),
            "{input:?}"
        );
        assert_eq!(expected.as_str(), input.trim().to_ascii_lowercase());
    }
    for input in ["", "auto", "reactive!", "pro-active", "none"] {
        assert_eq!(CompactionMode::parse(input), None, "{input:?}");
    }
    assert_eq!(CompactionMode::default(), CompactionMode::Reactive);
}

#[test]
fn reasoning_display_parse_aliases_and_cycle() {
    for input in ["off", "NONE", " false ", "0", "no"] {
        assert_eq!(
            ReasoningDisplayMode::parse(input),
            Some(ReasoningDisplayMode::Off),
            "{input:?}"
        );
    }
    for input in ["full", "all", "TRUE", "1", "yes", "on"] {
        assert_eq!(
            ReasoningDisplayMode::parse(input),
            Some(ReasoningDisplayMode::Full),
            "{input:?}"
        );
    }
    for input in ["current", "live", "ephemeral", "collapse"] {
        assert_eq!(
            ReasoningDisplayMode::parse(input),
            Some(ReasoningDisplayMode::Current),
            "{input:?}"
        );
    }
    for input in ["", "sometimes", "2", "full-current"] {
        assert_eq!(ReasoningDisplayMode::parse(input), None, "{input:?}");
    }
    // The cycle visits every mode exactly once before returning.
    let mut mode = ReasoningDisplayMode::Off;
    let mut seen = vec![mode];
    for _ in 0..2 {
        mode = mode.cycle();
        seen.push(mode);
    }
    assert_eq!(mode.cycle(), ReasoningDisplayMode::Off);
    assert_eq!(
        seen,
        vec![
            ReasoningDisplayMode::Off,
            ReasoningDisplayMode::Current,
            ReasoningDisplayMode::Full
        ]
    );
    assert_eq!(ReasoningDisplayMode::Off.label(), "Off");
    assert_eq!(ReasoningDisplayMode::Current.label(), "Current");
    assert_eq!(ReasoningDisplayMode::Full.label(), "Full");
}

#[test]
fn latex_and_update_channel_parse_tables() {
    for (input, expected) in [
        ("none", LatexRenderingMode::None),
        ("raw", LatexRenderingMode::None),
        ("OFF", LatexRenderingMode::None),
        ("unicode", LatexRenderingMode::Unicode),
        ("terminal", LatexRenderingMode::Unicode),
        (" text ", LatexRenderingMode::Unicode),
        ("image", LatexRenderingMode::Image),
        ("images", LatexRenderingMode::Image),
        ("png", LatexRenderingMode::Image),
    ] {
        assert_eq!(
            LatexRenderingMode::parse(input),
            Some(expected),
            "{input:?}"
        );
    }
    assert_eq!(LatexRenderingMode::parse("svg"), None);
    assert_eq!(LatexRenderingMode::default().as_str(), "image");

    for (input, expected) in [
        ("stable", UpdateChannel::Stable),
        ("release", UpdateChannel::Stable),
        (" MAIN ", UpdateChannel::Main),
        ("nightly", UpdateChannel::Main),
        ("edge", UpdateChannel::Main),
    ] {
        assert_eq!(UpdateChannel::parse(input), Some(expected), "{input:?}");
    }
    for input in ["", "manual", "beta", "stable-main"] {
        assert_eq!(UpdateChannel::parse(input), None, "{input:?}");
    }
    assert_eq!(UpdateChannel::Stable.to_string(), "stable");
    assert_eq!(UpdateChannel::Main.to_string(), "main");
    assert_eq!(UpdateChannel::default(), UpdateChannel::Stable);
}

#[test]
fn update_channel_deserialization_is_lenient_but_typed() {
    // Unknown names degrade to the default instead of failing the parse.
    let channel: UpdateChannel = json(r#""manual""#);
    assert_eq!(channel, UpdateChannel::Stable);
    let channel: UpdateChannel = json(r#""nightly""#);
    assert_eq!(channel, UpdateChannel::Main);
    // A non-string is still a hard type error, not a silent default.
    assert!(serde_json::from_str::<UpdateChannel>("3").is_err());
    assert!(serde_json::from_str::<UpdateChannel>("true").is_err());
    assert!(serde_json::from_str::<UpdateChannel>("null").is_err());
    // Serialization uses the canonical lowercase names.
    assert_eq!(
        serde_json::to_string(&UpdateChannel::Main).unwrap(),
        r#""main""#
    );
}

#[test]
fn cross_provider_failover_parse_and_serde() {
    assert_eq!(
        CrossProviderFailoverMode::parse(" manual "),
        Some(CrossProviderFailoverMode::Manual)
    );
    for input in ["countdown", "auto", "AUTOMATIC"] {
        assert_eq!(
            CrossProviderFailoverMode::parse(input),
            Some(CrossProviderFailoverMode::Countdown),
            "{input:?}"
        );
    }
    assert_eq!(CrossProviderFailoverMode::parse("never"), None);
    assert_eq!(CrossProviderFailoverMode::Manual.as_str(), "manual");
    assert_eq!(CrossProviderFailoverMode::default().as_str(), "countdown");
    // Serde is strict here: only the canonical names deserialize.
    let mode: CrossProviderFailoverMode = json(r#""manual""#);
    assert_eq!(mode, CrossProviderFailoverMode::Manual);
    assert!(serde_json::from_str::<CrossProviderFailoverMode>(r#""auto""#).is_err());
}

#[test]
fn swarm_mode_and_layout_parse_tables() {
    for (input, expected) in [
        ("visible", SwarmSpawnMode::Visible),
        ("headed", SwarmSpawnMode::Visible),
        ("headless", SwarmSpawnMode::Headless),
        (" INLINE ", SwarmSpawnMode::Inline),
        ("auto", SwarmSpawnMode::Auto),
    ] {
        assert_eq!(SwarmSpawnMode::parse(input), Some(expected), "{input:?}");
    }
    assert_eq!(SwarmSpawnMode::parse("window"), None);
    assert_eq!(SwarmSpawnMode::default(), SwarmSpawnMode::Inline);
    for mode in [
        SwarmSpawnMode::Visible,
        SwarmSpawnMode::Headless,
        SwarmSpawnMode::Inline,
        SwarmSpawnMode::Auto,
    ] {
        assert_eq!(SwarmSpawnMode::parse(mode.as_str()), Some(mode));
    }

    for (input, expected) in [
        ("vertical", SwarmStripLayout::Vertical),
        ("list", SwarmStripLayout::Vertical),
        ("horizontal", SwarmStripLayout::Horizontal),
        ("chips", SwarmStripLayout::Horizontal),
        (" STRIP ", SwarmStripLayout::Horizontal),
    ] {
        assert_eq!(SwarmStripLayout::parse(input), Some(expected), "{input:?}");
    }
    assert_eq!(SwarmStripLayout::parse("grid"), None);
    assert_eq!(SwarmStripLayout::default().as_str(), "vertical");
}

#[test]
fn web_search_engine_parse_and_serde_names() {
    for (input, expected) in [
        ("bing_rss", WebSearchEngine::BingRss),
        ("bing-rss", WebSearchEngine::BingRss),
        ("rss", WebSearchEngine::BingRss),
        ("duckduckgo", WebSearchEngine::Duckduckgo),
        ("DDG", WebSearchEngine::Duckduckgo),
        ("bing", WebSearchEngine::Bing),
        ("searxng", WebSearchEngine::Searxng),
        ("searx", WebSearchEngine::Searxng),
    ] {
        assert_eq!(WebSearchEngine::parse(input), Some(expected), "{input:?}");
    }
    for input in ["", "google", "bingrss", "duck"] {
        assert_eq!(WebSearchEngine::parse(input), None, "{input:?}");
    }
    // Serde accepts the aliases but always writes the canonical name.
    for alias in ["bing_rss", "bing-rss", "rss"] {
        let engine: WebSearchEngine = json(&format!(r#""{alias}""#));
        assert_eq!(engine, WebSearchEngine::BingRss);
    }
    assert_eq!(
        serde_json::to_string(&WebSearchEngine::BingRss).unwrap(),
        r#""bing_rss""#
    );
    assert!(serde_json::from_str::<WebSearchEngine>(r#""ddg""#).is_err());
}

#[test]
fn decision_plane_mode_predicates() {
    for (input, expected) in [
        ("off", DecisionPlaneMode::Off),
        ("observe", DecisionPlaneMode::Observe),
        (" SHADOW ", DecisionPlaneMode::Shadow),
        ("active", DecisionPlaneMode::Active),
    ] {
        assert_eq!(DecisionPlaneMode::parse(input), Some(expected), "{input:?}");
        assert_eq!(expected.as_str(), input.trim().to_ascii_lowercase());
    }
    assert_eq!(DecisionPlaneMode::parse("on"), None);
    assert!(!DecisionPlaneMode::Off.is_enabled());
    assert!(DecisionPlaneMode::Observe.is_enabled());
    assert!(DecisionPlaneMode::Shadow.is_enabled());
    assert!(!DecisionPlaneMode::Shadow.can_influence());
    assert!(DecisionPlaneMode::Active.can_influence());
    assert_eq!(DecisionPlaneMode::default(), DecisionPlaneMode::Observe);
}

#[test]
fn diff_display_mode_cycle_labels_and_aliases() {
    let order = [
        DiffDisplayMode::Off,
        DiffDisplayMode::Inline,
        DiffDisplayMode::FullInline,
        DiffDisplayMode::Pinned,
        DiffDisplayMode::File,
    ];
    for (index, mode) in order.iter().enumerate() {
        assert_eq!(mode.cycle(), order[(index + 1) % order.len()]);
    }
    assert_eq!(DiffDisplayMode::Off.label(), "OFF");
    assert_eq!(DiffDisplayMode::FullInline.label(), "Inline Full");
    assert!(DiffDisplayMode::Inline.is_inline());
    assert!(DiffDisplayMode::FullInline.is_inline());
    assert!(DiffDisplayMode::FullInline.is_full_inline());
    assert!(!DiffDisplayMode::Inline.is_full_inline());
    assert!(DiffDisplayMode::Pinned.is_pinned());
    assert!(DiffDisplayMode::File.is_file());
    assert!(DiffDisplayMode::Pinned.has_side_pane());
    assert!(DiffDisplayMode::File.has_side_pane());
    assert!(!DiffDisplayMode::Inline.has_side_pane());
    assert!(!DiffDisplayMode::Off.has_side_pane());

    for alias in [
        "full-inline",
        "full_inline",
        "fullinline",
        "inline-full",
        "inline_full",
        "inlinefull",
        "full",
    ] {
        let mode: DiffDisplayMode = json(&format!(r#""{alias}""#));
        assert_eq!(mode, DiffDisplayMode::FullInline, "{alias}");
    }
    assert_eq!(
        serde_json::to_string(&DiffDisplayMode::FullInline).unwrap(),
        r#""full-inline""#
    );
    assert!(serde_json::from_str::<DiffDisplayMode>(r#""side""#).is_err());
    assert_eq!(DiffDisplayMode::default(), DiffDisplayMode::Inline);
}

#[test]
fn small_display_enums_serde_names() {
    let mode: OverscrollStatusMode = json(r#""overscroll""#);
    assert_eq!(mode, OverscrollStatusMode::Overscroll);
    assert_eq!(mode.label(), "overscroll");
    assert_eq!(OverscrollStatusMode::default().label(), "on");
    assert!(serde_json::from_str::<OverscrollStatusMode>(r#""auto""#).is_err());

    for (name, expected) in [
        ("none", DiagramDisplayMode::None),
        ("inline", DiagramDisplayMode::None),
        ("off", DiagramDisplayMode::None),
        ("margin", DiagramDisplayMode::Margin),
        ("pinned", DiagramDisplayMode::Pinned),
    ] {
        let mode: DiagramDisplayMode = json(&format!(r#""{name}""#));
        assert_eq!(mode, expected, "{name}");
    }
    assert!(serde_json::from_str::<DiagramDisplayMode>(r#""side""#).is_err());

    let position: InfoWidgetPosition = json(r#""flow""#);
    assert_eq!(position, InfoWidgetPosition::Flow);
    assert_eq!(InfoWidgetPosition::default(), InfoWidgetPosition::Pinned);
    let pane: DiagramPanePosition = json(r#""top""#);
    assert_eq!(pane, DiagramPanePosition::Top);
    assert_eq!(DiagramPanePosition::default(), DiagramPanePosition::Side);
    let spacing: MarkdownSpacingMode = json(r#""document""#);
    assert_eq!(spacing, MarkdownSpacingMode::Document);
    assert_eq!(spacing.label(), "Document");
    assert_eq!(MarkdownSpacingMode::default().label(), "Compact");
}

#[test]
fn session_picker_action_alternate_and_kebab_names() {
    assert_eq!(
        SessionPickerResumeAction::CurrentTerminal.alternate(),
        SessionPickerResumeAction::NewTerminal
    );
    assert_eq!(
        SessionPickerResumeAction::NewTerminal.alternate(),
        SessionPickerResumeAction::CurrentTerminal
    );
    assert_eq!(
        SessionPickerResumeAction::default(),
        SessionPickerResumeAction::CurrentTerminal
    );
    let action: SessionPickerResumeAction = json(r#""new-terminal""#);
    assert_eq!(action, SessionPickerResumeAction::NewTerminal);
    assert!(serde_json::from_str::<SessionPickerResumeAction>(r#""new_terminal""#).is_err());
    assert!(serde_json::from_str::<SessionPickerResumeAction>(r#""tab""#).is_err());
}

// ---------------------------------------------------------------------------
// Section defaults and partial overrides
// ---------------------------------------------------------------------------

#[test]
fn compaction_defaults_and_partial_override() {
    let config: CompactionConfig = toml("");
    assert_eq!(config.mode, CompactionMode::Reactive);
    assert_eq!(config.lookahead_turns, 15);
    assert!((config.ewma_alpha - 0.3).abs() < f32::EPSILON);
    assert!((config.proactive_floor - 0.40).abs() < f32::EPSILON);
    assert_eq!(config.min_samples, 3);
    assert_eq!(config.stall_window, 5);
    assert_eq!(config.min_turns_between_compactions, 10);
    assert!((config.topic_shift_threshold - 0.45).abs() < f32::EPSILON);
    assert!((config.relevance_keep_threshold - 0.65).abs() < f32::EPSILON);
    assert_eq!(config.goal_window_turns, 5);

    // A partial section keeps the shipped defaults for everything else.
    let config: CompactionConfig = toml("mode = \"semantic\"\nlookahead_turns = 0\n");
    assert_eq!(config.mode, CompactionMode::Semantic);
    assert_eq!(config.lookahead_turns, 0);
    assert_eq!(config.min_samples, 3);
    assert!((config.ewma_alpha - 0.3).abs() < f32::EPSILON);
}

#[test]
fn compaction_numeric_boundaries_and_coercion_failures() {
    let config: CompactionConfig = json(r#"{"ewma_alpha": 1, "proactive_floor": 0}"#);
    assert_eq!(config.ewma_alpha, 1.0);
    assert_eq!(config.proactive_floor, 0.0);
    // TOML integers are i64, so the largest expressible count is i64::MAX.
    let config: CompactionConfig = toml("lookahead_turns = 9223372036854775807\n");
    assert_eq!(config.lookahead_turns, i64::MAX as usize);
    // Values beyond i64::MAX may be rejected by the TOML parser or accepted
    // depending on parser/version; either is acceptable as long as no panic.

    // Negative counts, fractional counts, and stringly numbers all fail
    // rather than coercing.
    assert!(toml::from_str::<CompactionConfig>("lookahead_turns = -1\n").is_err());
    assert!(toml::from_str::<CompactionConfig>("lookahead_turns = 1.5\n").is_err());
    assert!(toml::from_str::<CompactionConfig>("lookahead_turns = \"15\"\n").is_err());
    assert!(toml::from_str::<CompactionConfig>("ewma_alpha = \"0.3\"\n").is_err());
    assert!(toml::from_str::<CompactionConfig>("mode = \"auto\"\n").is_err());
    assert!(toml::from_str::<CompactionConfig>("mode = 3\n").is_err());
    // Out-of-range floats are accepted as-is: range checks live elsewhere.
    let config: CompactionConfig = toml("ewma_alpha = 2.5\n");
    assert!((config.ewma_alpha - 2.5).abs() < f32::EPSILON);
}

#[test]
fn agents_defaults_and_partial_override() {
    let config: AgentsConfig = toml("");
    assert_eq!(config.swarm_model, None);
    assert_eq!(config.swarm_spawn_mode, SwarmSpawnMode::Inline);
    assert_eq!(config.swarm_gallery_max_pct, None);
    assert_eq!(config.swarm_strip_layout, SwarmStripLayout::Vertical);
    assert!(config.memory_sidecar_enabled);
    assert_eq!(config.memory_rerank_cadence, 3);
    assert_eq!(config.memory_rerank_votes, 2);
    assert_eq!(config.memory_rerank_min_agree, 2);
    assert_eq!(config.memory_embedding_backend, "local");
    assert_eq!(config.swarm_max_concurrent_agents, 8);
    assert_eq!(config.plan_max_nodes, 40);
    assert_eq!(config.output_language, None);

    let config: AgentsConfig =
        toml("swarm_gallery_max_pct = 90\nmemory_sidecar_enabled = false\nplan_max_nodes = 0\n");
    assert_eq!(config.swarm_gallery_max_pct, Some(90));
    assert!(!config.memory_sidecar_enabled);
    assert_eq!(config.plan_max_nodes, 0);
    assert_eq!(config.swarm_max_concurrent_agents, 8);
}

#[test]
fn agents_numeric_boundaries() {
    let config: AgentsConfig = toml("swarm_gallery_max_pct = 255\n");
    assert_eq!(config.swarm_gallery_max_pct, Some(u8::MAX));
    assert!(toml::from_str::<AgentsConfig>("swarm_gallery_max_pct = 256\n").is_err());
    assert!(toml::from_str::<AgentsConfig>("swarm_gallery_max_pct = -1\n").is_err());
    assert!(toml::from_str::<AgentsConfig>("swarm_gallery_max_pct = 40.0\n").is_err());
    assert!(toml::from_str::<AgentsConfig>("memory_rerank_votes = \"2\"\n").is_err());
    assert!(toml::from_str::<AgentsConfig>("swarm_spawn_mode = \"window\"\n").is_err());
    // An explicit empty model string is distinct from an absent one.
    let config: AgentsConfig = toml("swarm_model = \"\"\n");
    assert_eq!(config.swarm_model.as_deref(), Some(""));
    let config: AgentsConfig = json(r#"{"swarm_model": null}"#);
    assert_eq!(config.swarm_model, None);
}

#[test]
fn feature_defaults_and_nested_decisions() {
    let config: FeatureConfig = toml("");
    assert!(config.memory);
    assert!(config.swarm);
    assert!(config.mermaid);
    assert!(config.auto_poke);
    assert!(!config.message_timestamps);
    assert!(!config.ai_session_titles);
    assert!(!config.persist_memory_injections);
    assert!(config.kv_cache_miss_notices);
    assert_eq!(config.update_channel, UpdateChannel::Stable);
    assert_eq!(config.decisions.mode, DecisionPlaneMode::Observe);
    assert_eq!(config.decisions.cache_max_entries, 1024);
    assert_eq!(config.decisions.cache_ttl_secs, 300);

    let config: FeatureConfig = toml(
        "memory = false\nupdate_channel = \"main\"\n[decisions]\nmode = \"active\"\ncache_ttl_secs = 0\n",
    );
    assert!(!config.memory);
    assert!(config.swarm, "sibling toggles keep their defaults");
    assert_eq!(config.update_channel, UpdateChannel::Main);
    assert_eq!(config.decisions.mode, DecisionPlaneMode::Active);
    assert_eq!(config.decisions.cache_ttl_secs, 0);
    assert_eq!(config.decisions.provider, "auto");
    assert!(config.decisions.fallback_enabled);
}

#[test]
fn feature_type_coercion_failures() {
    assert!(toml::from_str::<FeatureConfig>("memory = \"true\"\n").is_err());
    assert!(toml::from_str::<FeatureConfig>("memory = 1\n").is_err());
    assert!(toml::from_str::<FeatureConfig>("update_channel = 1\n").is_err());
    // An unknown channel name is lenient, unlike the boolean toggles.
    let config: FeatureConfig = toml("update_channel = \"manual\"\n");
    assert_eq!(config.update_channel, UpdateChannel::Stable);
    assert!(serde_json::from_str::<FeatureConfig>(r#"{"memory": null}"#).is_err());
    // `decisions` must not silently accept a non-object shape that would
    // mask config mistakes.
    assert!(serde_json::from_str::<FeatureConfig>(r#"{"decisions": "on"}"#).is_err());
}

#[test]
fn decision_plane_config_field_defaults() {
    let config: DecisionPlaneConfig = json("{}");
    assert_eq!(config, DecisionPlaneConfig::default());
    let config: DecisionPlaneConfig =
        json(r#"{"mode": "off", "cache_max_entries": 0, "fallback_enabled": false}"#);
    assert_eq!(config.mode, DecisionPlaneMode::Off);
    assert_eq!(config.cache_max_entries, 0);
    assert!(!config.fallback_enabled);
    assert!(config.cache_enabled);
    assert_eq!(config.model, "auto");

    assert!(serde_json::from_str::<DecisionPlaneConfig>(r#"{"mode": "on"}"#).is_err());
    assert!(serde_json::from_str::<DecisionPlaneConfig>(r#"{"cache_ttl_secs": -1}"#).is_err());
    assert!(serde_json::from_str::<DecisionPlaneConfig>(r#"{"cache_ttl_secs": 1.5}"#).is_err());
    let config: DecisionPlaneConfig = json(r#"{"cache_ttl_secs": 18446744073709551615}"#);
    assert_eq!(config.cache_ttl_secs, u64::MAX);
}

#[test]
fn websearch_defaults_and_fallback_list() {
    let config: WebSearchConfig = toml("");
    assert_eq!(config.engine, WebSearchEngine::BingRss);
    assert_eq!(
        config.fallback_engines,
        vec![WebSearchEngine::Bing, WebSearchEngine::Duckduckgo]
    );
    assert_eq!(config.bing_market, "en-US");
    assert_eq!(config.searxng_url, None);

    let config: WebSearchConfig = toml(
        "engine = \"searxng\"\nfallback_engines = []\nsearxng_url = \"https://search.example\"\n",
    );
    assert_eq!(config.engine, WebSearchEngine::Searxng);
    assert!(config.fallback_engines.is_empty());
    assert_eq!(
        config.searxng_url.as_deref(),
        Some("https://search.example")
    );

    // One bad entry poisons the whole list: engines deserialize strictly.
    assert!(
        toml::from_str::<WebSearchConfig>("fallback_engines = [\"bing\", \"nope\"]\n").is_err()
    );
    assert!(toml::from_str::<WebSearchConfig>("engine = \"google\"\n").is_err());
    assert!(toml::from_str::<WebSearchConfig>("fallback_engines = \"bing\"\n").is_err());
}

#[test]
fn gateway_and_safety_port_boundaries() {
    let config: GatewayConfig = toml("");
    assert!(!config.enabled);
    assert_eq!(config.port, 7643);
    assert_eq!(config.bind_addr, "127.0.0.1");

    for port in [0u16, 1, 65535] {
        let config: GatewayConfig = toml(&format!("port = {port}\n"));
        assert_eq!(config.port, port);
    }
    assert!(toml::from_str::<GatewayConfig>("port = 65536\n").is_err());
    assert!(toml::from_str::<GatewayConfig>("port = -1\n").is_err());
    assert!(toml::from_str::<GatewayConfig>("port = \"7643\"\n").is_err());
    assert!(toml::from_str::<GatewayConfig>("enabled = \"yes\"\n").is_err());

    let safety: SafetyConfig = toml("");
    assert_eq!(safety.email_smtp_port, 587);
    assert_eq!(safety.email_imap_port, 993);
    assert!(safety.desktop_notifications);
    assert!(!safety.email_enabled);
    assert!(toml::from_str::<SafetyConfig>("email_smtp_port = 70000\n").is_err());
}

#[test]
fn ambient_and_hooks_numeric_defaults() {
    let config: AmbientConfig = toml("");
    assert!(!config.enabled);
    assert_eq!(config.min_interval_minutes, 5);
    assert_eq!(config.max_interval_minutes, 120);
    assert!(config.pause_on_active_session);
    assert_eq!(config.work_branch_prefix, "ambient/");
    assert_eq!(config.api_daily_budget, None);

    let config: AmbientConfig = toml("api_daily_budget = 0\nmin_interval_minutes = 4294967295\n");
    assert_eq!(config.api_daily_budget, Some(0));
    assert_eq!(config.min_interval_minutes, u32::MAX);
    assert!(toml::from_str::<AmbientConfig>("min_interval_minutes = 4294967296\n").is_err());
    assert!(toml::from_str::<AmbientConfig>("api_daily_budget = -5\n").is_err());

    let hooks: HooksConfig = toml("");
    assert_eq!(hooks.pre_tool_timeout_ms, 5000);
    assert_eq!(hooks.pre_tool, None);
    let hooks: HooksConfig = toml("pre_tool_timeout_ms = 0\npre_tool = \"\"\n");
    assert_eq!(hooks.pre_tool_timeout_ms, 0);
    assert_eq!(hooks.pre_tool.as_deref(), Some(""));
    assert!(toml::from_str::<HooksConfig>("pre_tool_timeout_ms = -1\n").is_err());
}

#[test]
fn notifications_and_power_defaults() {
    let config: NotificationsConfig = toml("");
    assert!(config.turn_complete);
    assert_eq!(config.turn_complete_min_secs, 120);
    assert_eq!(config.turn_complete_todo_min_secs, 30);
    assert!(config.turn_complete_only_when_unfocused);
    assert_eq!(config.turn_complete_sound, "Glass");
    let config: NotificationsConfig = toml("turn_complete_sound = \"\"\nturn_complete = false\n");
    assert_eq!(config.turn_complete_sound, "");
    assert!(!config.turn_complete);
    assert_eq!(config.turn_complete_min_secs, 120);

    let power: PowerConfig = toml("");
    assert!(power.prevent_sleep_while_streaming);
    let power: PowerConfig = json(r#"{"prevent_sleep_while_streaming": false}"#);
    assert!(!power.prevent_sleep_while_streaming);
}

#[test]
fn sponsors_and_review_defaults() {
    let config: SponsorsConfig = toml("");
    assert!(config.enabled);
    assert!(config.endpoint.starts_with("https://"));
    let config: SponsorsConfig = toml("enabled = false\nendpoint = \"https://example.invalid\"\n");
    assert!(!config.enabled);
    assert_eq!(config.endpoint, "https://example.invalid");

    let review: AutoReviewConfig = toml("");
    assert!(!review.enabled);
    assert_eq!(review.model, None);
    let judge: AutoJudgeConfig = toml("enabled = true\nmodel = \"model-a\"\n");
    assert!(judge.enabled);
    assert_eq!(judge.model.as_deref(), Some("model-a"));
}

#[test]
fn terminal_and_auth_option_semantics() {
    let config: TerminalConfig = toml("");
    assert_eq!(config.spawn_hook, None);
    assert_eq!(config.focus_hook, None);
    assert_eq!(config.preferred, None);
    // An explicit empty hook is a deliberate "disable", distinct from absent.
    let config: TerminalConfig = toml("spawn_hook = \"\"\n");
    assert_eq!(config.spawn_hook.as_deref(), Some(""));
    let config: TerminalConfig = json(r#"{"spawn_hook": null}"#);
    assert_eq!(config.spawn_hook, None);
    assert!(serde_json::from_str::<TerminalConfig>(r#"{"spawn_hook": 3}"#).is_err());

    let auth: AuthConfig = toml("");
    assert!(auth.trusted_external_sources.is_empty());
    assert!(auth.trusted_external_source_paths.is_empty());
    let auth: AuthConfig = toml(
        "trusted_external_sources = [\"a\", \"b\"]\ntrusted_external_source_paths = [\"/tmp/x\"]\n",
    );
    assert_eq!(auth.trusted_external_sources, vec!["a", "b"]);
    assert_eq!(auth.trusted_external_source_paths, vec!["/tmp/x"]);
    assert!(toml::from_str::<AuthConfig>("trusted_external_sources = \"a\"\n").is_err());
    assert!(toml::from_str::<AuthConfig>("trusted_external_sources = [1]\n").is_err());
}

#[test]
fn launch_hotkeys_tri_state_and_entry_requirements() {
    let config: LaunchHotkeysConfig = toml("");
    assert_eq!(config.enabled, None);
    assert!(config.entries.is_empty());
    assert!(!config.imported);

    let config: LaunchHotkeysConfig =
        toml("enabled = false\nimported = true\n[[entries]]\nchord = \"cmd+;\"\ndir = \"$HOME\"\n");
    assert_eq!(config.enabled, Some(false));
    assert!(config.imported);
    assert_eq!(config.entries.len(), 1);
    assert_eq!(config.entries[0].label, "");
    assert!(!config.entries[0].self_dev);

    // Entries require both chord and dir; label/self_dev are the only
    // optional fields.
    assert!(toml::from_str::<LaunchHotkeysConfig>("[[entries]]\ndir = \"/tmp\"\n").is_err());
    assert!(toml::from_str::<LaunchHotkeysConfig>("[[entries]]\nchord = \"cmd+;\"\n").is_err());
    assert!(toml::from_str::<LaunchHotkeysConfig>("enabled = \"yes\"\n").is_err());
}

// ---------------------------------------------------------------------------
// Named provider profiles
// ---------------------------------------------------------------------------

#[test]
fn named_provider_defaults_and_type_aliases() {
    let config: NamedProviderConfig = toml("");
    assert_eq!(config.provider_type, NamedProviderType::OpenAiCompatible);
    assert_eq!(config.base_url, "");
    assert_eq!(config.auth, NamedProviderAuth::Bearer);
    assert!(!config.provider_routing);
    assert!(config.models.is_empty());
    assert_eq!(config.extra_body, None);
    assert_eq!(config.supports_reasoning_effort, None);

    for alias in ["openai-compatible", "openai_compatible"] {
        let config: NamedProviderConfig = toml(&format!("type = \"{alias}\"\n"));
        assert_eq!(config.provider_type, NamedProviderType::OpenAiCompatible);
    }
    let config: NamedProviderConfig = toml("type = \"openrouter\"\nauth = \"none\"\n");
    assert_eq!(config.provider_type, NamedProviderType::OpenRouter);
    assert_eq!(config.auth, NamedProviderAuth::None);
    assert!(toml::from_str::<NamedProviderConfig>("type = \"other\"\n").is_err());
    assert!(toml::from_str::<NamedProviderConfig>("auth = \"oauth\"\n").is_err());
}

#[test]
fn named_provider_model_context_window_aliases() {
    for alias in [
        "context_window",
        "context_limit",
        "context-length",
        "context-window",
        "context_length",
    ] {
        let model: NamedProviderModelConfig = json(&format!(r#"{{"id": "m", "{alias}": 128000}}"#));
        assert_eq!(model.context_window, Some(128000), "{alias}");
        assert!(model.input.is_empty());
    }
    // Supplying both the canonical name and an alias is a duplicate field.
    assert!(
        serde_json::from_str::<NamedProviderModelConfig>(
            r#"{"id": "m", "context_window": 1, "context_limit": 2}"#
        )
        .is_err()
    );
    assert!(serde_json::from_str::<NamedProviderModelConfig>(r#"{"context_window": -1}"#).is_err());
    let model: NamedProviderModelConfig = json(r#"{"input": ["text", "image"]}"#);
    assert_eq!(model.id, "");
    assert_eq!(model.input, vec!["text", "image"]);
}

#[test]
fn named_provider_extra_body_and_skip_serializing() {
    let config: NamedProviderConfig = toml("[extra_body]\nthinking = true\nlevel = \"high\"\n");
    let extra = config.extra_body.expect("extra body table");
    assert_eq!(extra["thinking"], serde_json::json!(true));
    assert_eq!(extra["level"], serde_json::json!("high"));

    // Empty model lists and absent options stay out of the serialized form.
    let encoded = serde_json::to_string(&NamedProviderConfig::default()).unwrap();
    assert!(!encoded.contains("models"), "{encoded}");
    assert!(!encoded.contains("extra_body"), "{encoded}");
    assert!(!encoded.contains("supports_reasoning_effort"), "{encoded}");

    let config: NamedProviderConfig = toml("supports-reasoning-effort = false\n");
    assert_eq!(config.supports_reasoning_effort, Some(false));
    let config: NamedProviderConfig = toml("reasoning_effort = true\n");
    assert_eq!(config.supports_reasoning_effort, Some(true));
}

// ---------------------------------------------------------------------------
// Display section depth
// ---------------------------------------------------------------------------

#[test]
fn display_defaults_table() {
    let display: DisplayConfig = toml("");
    assert_eq!(display.diff_mode, DiffDisplayMode::Inline);
    assert!(!display.queue_mode);
    assert!(display.auto_server_reload);
    assert!(display.mouse_capture);
    assert!(!display.debug_socket);
    assert!(display.emoji);
    assert!(!display.centered);
    assert!(!display.show_thinking);
    assert_eq!(display.diagram_mode, DiagramDisplayMode::None);
    assert_eq!(display.markdown_spacing, MarkdownSpacingMode::Compact);
    assert_eq!(display.latex_rendering, LatexRenderingMode::Image);
    assert!(display.pin_images);
    assert_eq!(display.animation_fps, 20);
    assert_eq!(display.redraw_fps, 60);
    assert!(display.native_scrollbars.chat);
    assert!(display.native_scrollbars.side_panel);
    assert_eq!(display.overscroll_status, OverscrollStatusMode::On);
    assert!(display.keybinding_hints);
    assert!(display.external_sessions);
    assert!(!display.active_sessions_manager);
    assert!(display.colors.is_empty());
    assert!(display.disabled_animations.is_empty());
}

#[test]
fn display_partial_and_nested_scrollbars() {
    let display: DisplayConfig =
        toml("centered = true\nanimation_fps = 1\n[native_scrollbars]\nchat = false\n");
    assert!(display.centered);
    assert_eq!(display.animation_fps, 1);
    assert_eq!(display.redraw_fps, 60);
    assert!(!display.native_scrollbars.chat);
    assert!(display.native_scrollbars.side_panel);

    let display: DisplayConfig = json(r##"{"colors": {"user": "#8ab4f8", "accent": "#fff"}}"##);
    assert_eq!(display.colors.len(), 2);
    assert_eq!(display.colors["user"], "#8ab4f8");
    assert!(serde_json::from_str::<DisplayConfig>(r#"{"colors": {"user": 3}}"#).is_err());
    assert!(serde_json::from_str::<DisplayConfig>(r#"{"native_scrollbars": true}"#).is_err());
}

#[test]
fn display_numeric_and_bool_coercion_failures() {
    assert!(toml::from_str::<DisplayConfig>("animation_fps = -1\n").is_err());
    assert!(toml::from_str::<DisplayConfig>("animation_fps = 20.5\n").is_err());
    assert!(toml::from_str::<DisplayConfig>("animation_fps = \"20\"\n").is_err());
    assert!(toml::from_str::<DisplayConfig>("centered = \"true\"\n").is_err());
    assert!(toml::from_str::<DisplayConfig>("centered = 1\n").is_err());
    assert!(serde_json::from_str::<DisplayConfig>(r#"{"centered": null}"#).is_err());
    let display: DisplayConfig = toml("animation_fps = 4294967295\nredraw_fps = 0\n");
    assert_eq!(display.animation_fps, u32::MAX);
    assert_eq!(display.redraw_fps, 0);
}

#[test]
fn display_legacy_show_diffs_precedence() {
    // The legacy boolean wins over an explicitly configured diff mode once
    // compatibility is applied, and is consumed in the process.
    let mut display: DisplayConfig = toml("diff_mode = \"pinned\"\nshow_diffs = false\n");
    display.apply_legacy_compat();
    assert_eq!(display.diff_mode, DiffDisplayMode::Off);
    display.apply_legacy_compat();
    assert_eq!(display.diff_mode, DiffDisplayMode::Off);

    let mut display: DisplayConfig = toml("diff_mode = \"off\"\nshow_diffs = true\n");
    display.apply_legacy_compat();
    assert_eq!(display.diff_mode, DiffDisplayMode::Inline);

    // Without the legacy key, applying compat is a no-op.
    let mut display: DisplayConfig = toml("diff_mode = \"file\"\n");
    display.apply_legacy_compat();
    assert_eq!(display.diff_mode, DiffDisplayMode::File);
}

#[test]
fn display_reasoning_null_and_legacy_fallback() {
    let display: DisplayConfig = json(r#"{"reasoning_display": null, "show_thinking": true}"#);
    assert!(!display.has_explicit_reasoning_display());
    assert_eq!(display.reasoning_display(), ReasoningDisplayMode::Full);
    assert!(display.reasoning_enabled());

    let display: DisplayConfig = json(r#"{"show_thinking": false}"#);
    assert_eq!(display.reasoning_display(), ReasoningDisplayMode::Off);
    assert!(!display.reasoning_enabled());

    // A non-string reasoning value is a type error, not leniency.
    assert!(serde_json::from_str::<DisplayConfig>(r#"{"reasoning_display": true}"#).is_err());
    assert!(serde_json::from_str::<DisplayConfig>(r#"{"diff_mode": 3}"#).is_err());
}

#[test]
fn display_toml_round_trip_preserves_choices() {
    let display: DisplayConfig = toml(
        "centered = true\ndiff_mode = \"full-inline\"\nanimation_fps = 30\ntheme = \"dark\"\n",
    );
    let encoded = toml::to_string(&display).expect("display config serializes");
    let decoded: DisplayConfig = toml(&encoded);
    assert!(decoded.centered);
    assert_eq!(decoded.diff_mode, DiffDisplayMode::FullInline);
    assert_eq!(decoded.animation_fps, 30);
    assert_eq!(decoded.theme, "dark");
}

// ---------------------------------------------------------------------------
// Keybindings
// ---------------------------------------------------------------------------

#[test]
fn keybindings_config_defaults_come_from_registry() {
    let config = KeybindingsConfig::default();
    let platform = KeybindingPlatform::current();
    assert_eq!(
        config.scroll_up,
        default_binding("scroll_up", platform).unwrap()
    );
    assert_eq!(
        config.open_resume,
        default_binding("open_resume", platform).unwrap()
    );
    assert_eq!(
        config.session_picker_enter,
        SessionPickerResumeAction::CurrentTerminal
    );
    assert_eq!(
        config.new_terminal,
        default_binding("new_terminal", platform).unwrap()
    );
    // Unbound-by-default actions stay empty rather than inventing a chord.
    assert_eq!(config.scroll_up_fallback, "");
    assert_eq!(config.scroll_down_fallback, "");
}

#[test]
fn keybindings_partial_override_and_empty_disable() {
    let config: KeybindingsConfig = toml(
        "scroll_up = \"ctrl+u\"\nopen_resume = \"\"\nsession_picker_enter = \"new-terminal\"\n",
    );
    assert_eq!(config.scroll_up, "ctrl+u");
    assert_eq!(config.open_resume, "");
    assert_eq!(
        config.session_picker_enter,
        SessionPickerResumeAction::NewTerminal
    );
    assert_eq!(config.scroll_down, KeybindingsConfig::default().scroll_down);
    assert!(toml::from_str::<KeybindingsConfig>("session_picker_enter = \"tab\"\n").is_err());
    assert!(toml::from_str::<KeybindingsConfig>("scroll_up = 3\n").is_err());
}

#[test]
fn keybinding_bound_value_table() {
    for value in ["ctrl+k", " alt+h ", "cmd+;", "none+", "off-duty"] {
        assert!(is_bound_value(value), "{value:?}");
    }
    for value in ["", "   ", "none", "NONE", "off", "disabled", " Disabled "] {
        assert!(!is_bound_value(value), "{value:?}");
    }
}

#[test]
fn keybinding_platform_and_provenance_labels() {
    assert_eq!(
        KeybindingPlatform::MacOs.counterpart(),
        KeybindingPlatform::Other
    );
    assert_eq!(
        KeybindingPlatform::Other.counterpart(),
        KeybindingPlatform::MacOs
    );
    assert_eq!(KeybindingPlatform::MacOs.label(), "macOS");
    assert_eq!(KeybindingPlatform::Other.label(), "Windows/Linux");
    assert_eq!(KeybindingProvenance::Dev.label(), "dev-chosen");
    assert_eq!(KeybindingProvenance::Ai.label(), "ai-chosen");
    assert_eq!(KeybindingProvenance::Automatic.label(), "automatic");
    assert!(KeybindingProvenance::Dev.is_explicit());
    assert!(KeybindingProvenance::Ai.is_explicit());
    assert!(!KeybindingProvenance::Automatic.is_explicit());

    assert!(PlatformDefault::dev("alt+h").is_bound());
    assert!(PlatformDefault::ai("alt+h").is_bound());
    assert!(PlatformDefault::auto("alt+h").is_bound());
    assert!(!PlatformDefault::unbound(KeybindingProvenance::Dev).is_bound());
    assert!(!PlatformDefault::dev("none").is_bound());
}

#[test]
fn keybinding_registry_lookup_contract() {
    assert!(keybinding_default("scroll_up").is_some());
    assert!(
        keybinding_default("Scroll_Up").is_none(),
        "ids are case-sensitive"
    );
    assert!(keybinding_default("").is_none());
    assert!(keybinding_default("no_such_action").is_none());
    assert_eq!(
        default_binding("no_such_action", KeybindingPlatform::MacOs),
        None
    );
    assert_eq!(default_binding_or("no_such_action", "ctrl+z"), "ctrl+z");
    let known = default_binding_or("scroll_up", "ctrl+z");
    assert_eq!(
        known,
        default_binding("scroll_up", KeybindingPlatform::current()).unwrap()
    );
    // Every registry entry carries a description for diagnostics.
    assert!(!KEYBINDING_DEFAULTS.is_empty());
    for entry in KEYBINDING_DEFAULTS {
        assert!(!entry.id.is_empty());
        assert!(!entry.description.is_empty(), "{}", entry.id);
        assert_eq!(
            entry.binding_for(KeybindingPlatform::MacOs),
            entry.macos.binding
        );
        assert_eq!(
            entry.binding_for(KeybindingPlatform::Other),
            entry.other.binding
        );
    }
    let report = keybinding_defaults_report();
    assert!(report.contains("scroll_up"), "{report}");
    assert!(report.contains("macOS"), "{report}");
}

// ---------------------------------------------------------------------------
// Provider section (numeric/streaming fields only)
// ---------------------------------------------------------------------------

#[test]
fn provider_streaming_defaults_and_boundaries() {
    let config: ProviderConfig = toml("");
    assert_eq!(config.stream_idle_timeout_secs, 300);
    assert_eq!(config.stream_response_header_timeout_secs, 600);
    assert_eq!(config.stream_max_attempts, 30);
    assert_eq!(config.openai_native_compaction_threshold_tokens, 100_000);
    assert_eq!(config.openai_native_compaction_mode, "auto");
    assert!(config.preserve_reasoning_context);
    assert!(config.same_provider_account_failover);
    assert_eq!(
        config.cross_provider_failover,
        CrossProviderFailoverMode::Countdown
    );
    assert_eq!(config.model_picker_providers, None);

    let config: ProviderConfig = toml(
        "stream_idle_timeout_secs = 0\nstream_max_attempts = 4294967295\nmodel_picker_providers = []\n",
    );
    assert_eq!(config.stream_idle_timeout_secs, 0);
    assert_eq!(config.stream_max_attempts, u32::MAX);
    assert_eq!(config.model_picker_providers, Some(Vec::new()));

    assert!(toml::from_str::<ProviderConfig>("stream_max_attempts = -1\n").is_err());
    assert!(toml::from_str::<ProviderConfig>("stream_max_attempts = 4294967296\n").is_err());
    assert!(toml::from_str::<ProviderConfig>("preserve_reasoning_context = \"yes\"\n").is_err());
    assert!(toml::from_str::<ProviderConfig>("cross_provider_failover = \"auto\"\n").is_err());
}

#[test]
fn shipped_default_matching_logic() {
    let shipped = Some("value-a".to_string());
    assert!(matches_shipped_default(&None, &shipped));
    assert!(matches_shipped_default(&Some(String::new()), &shipped));
    assert!(matches_shipped_default(&Some("   ".to_string()), &shipped));
    assert!(matches_shipped_default(
        &Some("value-a".to_string()),
        &shipped
    ));
    assert!(matches_shipped_default(
        &Some("  value-a  ".to_string()),
        &shipped
    ));
    assert!(!matches_shipped_default(
        &Some("value-b".to_string()),
        &shipped
    ));
    assert!(!matches_shipped_default(
        &Some("VALUE-A".to_string()),
        &shipped
    ));
    // With no shipped default, only absence/blank counts as implicit.
    assert!(matches_shipped_default(&None, &None));
    assert!(matches_shipped_default(&Some(" ".to_string()), &None));
    assert!(!matches_shipped_default(
        &Some("value-a".to_string()),
        &None
    ));
}

// ---------------------------------------------------------------------------
// Unknown keys, malformed documents, aggregate Config
// ---------------------------------------------------------------------------

#[test]
fn unknown_keys_are_ignored_at_every_level() {
    let display: DisplayConfig = toml("centered = true\nfuture_option = 3\n");
    assert!(display.centered);
    let features: FeatureConfig = json(r#"{"memory": false, "future": {"nested": [1, 2]}}"#);
    assert!(!features.memory);
    let config: Config = toml("future_section = 1\n[display]\ncentered = true\nunknown = \"x\"\n");
    assert!(config.display.centered);
    let config: Config = json(r#"{"future": true, "gateway": {"port": 9000, "future": 1}}"#);
    assert_eq!(config.gateway.port, 9000);
}

#[test]
fn malformed_documents_fail() {
    assert!(toml::from_str::<DisplayConfig>("centered = tru\n").is_err());
    assert!(toml::from_str::<DisplayConfig>("[display\n").is_err());
    assert!(toml::from_str::<DisplayConfig>("centered = true\ncentered = false\n").is_err());
    assert!(serde_json::from_str::<DisplayConfig>(r#"{"centered": true,}"#).is_err());
    assert!(serde_json::from_str::<DisplayConfig>("[true]").is_err());
    assert!(serde_json::from_str::<DisplayConfig>("null").is_err());
    assert!(serde_json::from_str::<DisplayConfig>("\"centered\"").is_err());
    assert!(toml::from_str::<Config>("[display]\ncentered = \"yes\"\n").is_err());
    assert!(toml::from_str::<Config>("display = 3\n").is_err());
}

#[test]
fn aggregate_config_sections_parse_together() {
    let config: Config = toml(
        "[display]\ncentered = true\n\
         [features]\nupdate_channel = \"main\"\n\
         [gateway]\nenabled = true\nport = 0\n\
         [compaction]\nmode = \"proactive\"\n\
         [agents]\nplan_max_nodes = 12\n\
         [providers.gateway-a]\nbase_url = \"https://example.invalid/v1\"\n\
         [providers.gateway-b]\ntype = \"openrouter\"\n",
    );
    assert!(config.display.centered);
    assert_eq!(config.features.update_channel, UpdateChannel::Main);
    assert!(config.gateway.enabled);
    assert_eq!(config.gateway.port, 0);
    assert_eq!(config.compaction.mode, CompactionMode::Proactive);
    assert_eq!(config.agents.plan_max_nodes, 12);
    assert_eq!(config.providers.len(), 2);
    assert_eq!(
        config.providers["gateway-a"].base_url,
        "https://example.invalid/v1"
    );
    assert_eq!(
        config.providers["gateway-b"].provider_type,
        NamedProviderType::OpenRouter
    );
    // Untouched sections keep their defaults.
    assert_eq!(config.hooks.pre_tool_timeout_ms, 5000);
    assert_eq!(config.websearch.engine, WebSearchEngine::BingRss);
}

#[test]
fn aggregate_config_empty_document_is_all_defaults() {
    let config: Config = toml("");
    assert!(!config.display.centered);
    assert_eq!(config.gateway.port, 7643);
    assert_eq!(config.features.update_channel, UpdateChannel::Stable);
    assert!(config.providers.is_empty());
    assert_eq!(config.permissions.mode, "");
    assert_eq!(config.tools.profile, "");
    assert!(config.tools.enabled.is_empty());
}

// ---------------------------------------------------------------------------
// Tool profile selection and permission policy (public config API)
// ---------------------------------------------------------------------------

#[test]
fn tool_selection_profiles() {
    let selection = ToolConfig::default().selection();
    assert_eq!(selection.allowed_tools, None);
    assert!(selection.disabled_tools.is_empty());

    for profile in ["", "full", " FULL "] {
        let config = ToolConfig {
            profile: profile.to_string(),
            ..ToolConfig::default()
        };
        assert_eq!(config.allowed_tools(), None, "{profile:?}");
        assert!(config.validate_profile().is_ok());
    }
    for profile in ["none", "off", "disabled", "bogus-profile"] {
        let config = ToolConfig {
            profile: profile.to_string(),
            ..ToolConfig::default()
        };
        assert_eq!(
            config.allowed_tools(),
            Some(std::collections::HashSet::new()),
            "{profile:?} must fail closed"
        );
    }
    let bogus = ToolConfig {
        profile: "bogus-profile".to_string(),
        ..ToolConfig::default()
    };
    let error = bogus.validate_profile().unwrap_err();
    assert!(error.contains("bogus-profile"), "{error}");
    assert!(error.contains("full"), "{error}");
}

#[test]
fn tool_selection_minimal_and_acp_sets() {
    let minimal = ToolConfig {
        profile: "minimal".to_string(),
        ..ToolConfig::default()
    }
    .allowed_tools()
    .expect("minimal restricts the toolset");
    assert!(minimal.contains("bash"));
    assert!(minimal.contains("alphagrep"));
    assert!(!minimal.contains("batch"));

    let acp = ToolConfig {
        profile: "acp".to_string(),
        ..ToolConfig::default()
    }
    .allowed_tools()
    .expect("acp restricts the toolset");
    assert!(acp.contains("batch"));
    assert!(minimal.is_subset(&acp));
    assert_eq!(acp.len(), minimal.len() + 1);

    for alias in ["lite", "small"] {
        let config = ToolConfig {
            profile: alias.to_string(),
            ..ToolConfig::default()
        };
        assert_eq!(config.allowed_tools(), Some(minimal.clone()), "{alias}");
    }
}

#[test]
fn tool_selection_enabled_disabled_precedence() {
    // An explicit allow-list beats the profile, and disabled wins over both.
    let config = ToolConfig {
        profile: "none".to_string(),
        enabled: vec!["bash".to_string(), "read".to_string()],
        disabled: vec!["read".to_string()],
        ..ToolConfig::default()
    };
    let selection = config.selection();
    let allowed = selection.allowed_tools.expect("explicit allow-list");
    assert!(allowed.contains("bash"));
    assert!(!allowed.contains("read"));
    assert!(selection.disabled_tools.contains("read"));

    // "*" / "all" lift the allow-list but disabled entries still apply via
    // apply_to_allowed_set.
    for marker in ["*", "all", " ALL "] {
        let config = ToolConfig {
            enabled: vec![marker.to_string()],
            disabled: vec!["bash".to_string()],
            ..ToolConfig::default()
        };
        assert_eq!(config.allowed_tools(), None, "{marker:?}");
        let mut allowed: std::collections::HashSet<String> =
            ["bash".to_string(), "read".to_string()]
                .into_iter()
                .collect();
        config.apply_to_allowed_set(&mut allowed);
        assert_eq!(
            allowed,
            ["read".to_string()].into_iter().collect(),
            "{marker:?}"
        );
    }
}

#[test]
fn tool_selection_normalizes_names_and_drops_blanks() {
    let config = ToolConfig {
        enabled: vec![
            " shell ".to_string(),
            "\"read_file\"".to_string(),
            "".to_string(),
            "   ".to_string(),
        ],
        disabled: vec!["".to_string()],
        ..ToolConfig::default()
    };
    let selection = config.selection();
    let allowed = selection.allowed_tools.expect("explicit allow-list");
    assert!(
        allowed.contains("bash"),
        "shell resolves to bash: {allowed:?}"
    );
    assert!(allowed.contains("read"), "read_file resolves to read");
    assert_eq!(allowed.len(), 2);
    assert!(selection.disabled_tools.is_empty());

    // disable_base_tools with no allow-list exposes nothing.
    let config = ToolConfig {
        disable_base_tools: true,
        ..ToolConfig::default()
    };
    assert_eq!(
        config.allowed_tools(),
        Some(std::collections::HashSet::new())
    );
    // ...but an explicit allow-list still works under it.
    let config = ToolConfig {
        disable_base_tools: true,
        enabled: vec!["bash".to_string()],
        ..ToolConfig::default()
    };
    assert!(config.allowed_tools().unwrap().contains("bash"));
}

#[test]
fn permission_policy_mode_and_external_directory() {
    let policy = PermissionsConfig::default().policy();
    assert_eq!(format!("{:?}", policy.mode), "Build");
    assert!(!policy.allow_env_read);
    assert_eq!(policy.external_directory_ask, None);

    for (mode, expected) in [
        ("plan", "Plan"),
        ("build", "Build"),
        ("ask", "Ask"),
        ("auto", "Auto"),
        (" PLAN ", "Plan"),
        ("bogus", "Plan"),
    ] {
        let config = PermissionsConfig {
            mode: mode.to_string(),
            ..PermissionsConfig::default()
        };
        assert_eq!(format!("{:?}", config.policy().mode), expected, "{mode:?}");
    }

    for (value, expected) in [
        ("ask", Some(true)),
        ("deny", Some(true)),
        ("allow", Some(false)),
        (" ALLOW ", Some(false)),
        ("", None),
        ("sometimes", None),
    ] {
        let config = PermissionsConfig {
            external_directory: value.to_string(),
            ..PermissionsConfig::default()
        };
        assert_eq!(
            config.policy().external_directory_ask,
            expected,
            "{value:?}"
        );
    }

    let config: PermissionsConfig = toml("mode = \"plan\"\nallow_env_read = true\n");
    assert!(config.policy().allow_env_read);
    assert!(toml::from_str::<PermissionsConfig>("allow_env_read = \"yes\"\n").is_err());
}
