use super::*;
use crate::alphacode_tui::auth::{AuthState, AuthStatus, ProviderAuth};
use crate::alphacode_tui::message::Message;
use crate::alphacode_tui::provider::{EventStream, Provider};
use crate::alphacode_tui::tool::Registry;
use anyhow::Result;
use async_trait::async_trait;
use std::sync::Arc;

#[test]
fn workspace_header_keeps_three_rows_or_yields_to_short_terminals() {
    // Short and narrow terminals keep the identity-only strip.
    assert_eq!(workspace_header_height(100, 8, 2), 1);
    assert_eq!(workspace_header_height(40, 12, 2), 2);
    assert_eq!(workspace_header_height(40, 24, 1), 1);
    assert_eq!(workspace_header_height(40, 24, 0), 0);
    assert_eq!(workspace_header_height(100, 5, 1), 0);
    assert_eq!(workspace_header_height(6, 40, 30), 0);
}

#[test]
fn workspace_header_reserves_the_pinned_banner_on_tall_terminals() {
    // At or above the banner threshold the band is the identity strip
    // plus the full wordmark (block art + separator row at these
    // widths), never a clipped logo.
    for (width, height, available) in [(100, 48, 40), (100, 24, 16), (120, 30, 20)] {
        assert_eq!(
            workspace_header_height(width, height, available),
            3 + header_wordmark_rows(width) as u16,
            "header at {width}x{height}"
        );
    }
    // Below the threshold the band stays the compact identity strip,
    // however many spare rows the layout offers.
    for (width, height, available) in [(100, 23, 40), (100, 18, 16), (120, 20, 20)] {
        assert_eq!(
            workspace_header_height(width, height, available),
            3.min(available),
            "header at {width}x{height}"
        );
    }
    // A tall terminal whose spare rows cannot hold identity + wordmark
    // falls back to the compact strip rather than clipping the logo.
    assert_eq!(workspace_header_height(100, 30, 9), 3);
    assert_eq!(workspace_header_height(100, 30, 10), 10);
}

#[test]
fn header_uses_the_public_label_for_internal_model_aliases() {
    let alias = crate::alphacode_provider_metadata::route_cloak::free_route_default_model();
    assert_eq!(
        header_model_display_name(&alias, ""),
        crate::alphacode_provider_metadata::internal_model_display_name(&alias).unwrap()
    );
}

/// Substring matching on "opus"/"sonnet"/"haiku" used to rename any model
/// that happened to contain a family word, including local fine-tunes and
/// other vendors' models that borrowed the name.
#[test]
fn only_genuine_anthropic_ids_are_labelled_claude() {
    for model in [
        "claude-opus-4-5-20251101",
        "claude-sonnet-4-6",
        "claude-haiku-4-5",
        "anthropic/claude-sonnet-4",
    ] {
        assert!(
            is_anthropic_model_id(model),
            "{model} is an Anthropic model and should be labelled as one"
        );
    }
    for model in [
        "qwen3:8b",
        "llama3.2:3b",
        "mistral-sonnet-finetune",
        "deepseek/sonnet-tweaked",
        "my-sonnet-4-copy",
        "alpha",
        "",
    ] {
        assert!(
            !is_anthropic_model_id(model),
            "{model} is not an Anthropic model and must not be renamed to Claude"
        );
    }
}

#[test]
fn a_non_anthropic_id_keeps_its_own_name() {
    // The reported symptom end to end: a local model arrived labelled
    // "Claude Sonnet".
    for (model, provider) in [
        ("qwen3:8b", "ollama"),
        ("llama3.2:3b", "Ollama"),
        ("my-sonnet-4-copy", "Local"),
    ] {
        let label = header_model_display_name(model, provider);
        assert!(
            !label.contains("Claude") && !label.contains("Sonnet"),
            "{model} rendered as {label:?}"
        );
    }
}

#[test]
fn anthropic_ids_still_render_their_curated_names() {
    for (model, provider, expected) in [
        ("claude-opus-4-5-20251101", "anthropic", "Claude 4.5 Opus"),
        ("claude-sonnet-4-5", "anthropic", "Claude 4.5 Sonnet"),
        ("claude-haiku-4-5", "anthropic", "Claude 4.5 Haiku"),
    ] {
        assert_eq!(
            header_model_display_name(model, provider),
            expected,
            "regression: {model} lost its curated display name"
        );
    }
}

struct MockProvider;

#[async_trait]
impl Provider for MockProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[crate::message::ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        Err(anyhow::anyhow!(
            "Mock provider should not be used for streaming completions in ui header tests"
        ))
    }

    fn name(&self) -> &str {
        "mock"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(MockProvider)
    }
}

/// Point `ALPHACODE_HOME` at a shared scratch directory when it is unset.
///
/// Serialized against tests that scope their own `ALPHACODE_HOME` under
/// `lock_test_env`: without it this helper observes the gap between their
/// cleanup and their next `set_var` and repoints `ALPHACODE_HOME` at the
/// scratch home while that test is still running.
///
/// The lock is never waited on. Header render tests hold the render-state
/// lock for their whole body and only then build an app, so a blocking
/// acquisition here inverts the order against a test that holds the env lock
/// and is itself waiting for the render lock, and the pair deadlocks. The
/// lock is skipped when this thread already owns it (owning it already makes
/// the transition exclusive) and otherwise polled briefly.
fn ensure_test_alphacode_home_if_unset() {
    if std::env::var_os("ALPHACODE_HOME").is_some() {
        return;
    }

    let held_by_this_thread = crate::storage::test_env_lock_held_by_current_thread();
    let _env_lock = if held_by_this_thread {
        None
    } else {
        crate::storage::try_test_env_lock_for(std::time::Duration::from_secs(2))
    };
    if !held_by_this_thread && _env_lock.is_none() {
        // Owned by another test right now: writing the scratch home would
        // land inside its scope, so leave the variable alone. Readers still
        // resolve to the scratch home while it is unset.
        return;
    }

    let path = crate::storage::shared_test_alphacode_home();
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", path);
}

fn create_test_app() -> crate::alphacode_tui::tui::app::App {
    ensure_test_alphacode_home_if_unset();

    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let rt = tokio::runtime::Runtime::new().expect("test runtime");
    let registry = rt.block_on(Registry::new(provider.clone()));
    crate::alphacode_tui::tui::app::App::new_for_test_harness(provider, registry)
}

fn rendered_header_lines(app: &crate::alphacode_tui::tui::app::App, width: u16) -> Vec<String> {
    build_persistent_header(app, width)
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
        .collect()
}

fn flatten(lines: &[Line<'_>]) -> String {
    lines
        .iter()
        .flat_map(|line| line.spans.iter())
        .map(|span| span.content.as_ref())
        .collect()
}

#[test]
fn left_aligned_mode_keeps_persistent_header_left_aligned() {
    let mut app = create_test_app();
    app.set_centered(false);

    let lines = build_persistent_header(&app, 80);
    let non_empty: Vec<&Line<'_>> = lines
        .iter()
        .filter(|line| !line.spans.iter().all(|span| span.content.trim().is_empty()))
        .collect();

    assert!(!non_empty.is_empty(), "expected persistent header lines");
    assert!(
        non_empty
            .iter()
            .all(|line| line.alignment == Some(Alignment::Left)),
        "persistent header should be left aligned: {non_empty:?}"
    );
}

#[test]
fn gradient_separator_produces_output() {
    let line = build_gradient_separator(80);
    assert!(
        !line.spans.is_empty(),
        "gradient separator should produce output"
    );
}

/// The separator must occupy exactly one row after wrapping.
///
/// Header lines are wrapped at `width - 1` before rendering, so a
/// separator drawn at exactly `width` always spilled its last cell onto an
/// extra row: the frame showed the full rule followed by a lone dash, at
/// every terminal size. `wrap_lines` is the same function
/// `prepare_header_cached` uses, so this measures the real pipeline.
#[test]
fn gradient_separator_occupies_one_row_after_wrapping() {
    let app = create_test_app();
    for width in [200u16, 160, 120, 100, 80, 60, 40, 24] {
        let (persistent, _) = build_header_sections(&app, width);
        let separators: Vec<Line<'static>> = persistent
            .into_iter()
            .filter(|line| {
                let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                !text.is_empty() && text.chars().all(|ch| ch == '\u{2500}')
            })
            .collect();
        assert_eq!(
            separators.len(),
            1,
            "expected exactly one gradient separator at width {width}"
        );
        let wrapped = crate::alphacode_tui_markdown::wrap_lines(separators, width as usize);
        assert_eq!(
            wrapped.len(),
            1,
            "separator wrapped into {} rows at width {width}; \
                 it must stay one row so the header height is stable",
            wrapped.len()
        );
    }
}

/// A truncated header line must not end in a dangling separator.
///
/// The middle dot before "/model to switch" was pushed independently of the
/// hint, so on a terminal too narrow for the hint the model line still
/// ended in " . " -- which reads as a string cut off mid-way rather than
/// one that deliberately omitted a section.
#[test]
fn model_line_never_ends_with_a_dangling_separator() {
    let app = create_test_app();
    for width in [200u16, 120, 80, 60, 44, 40, 30, 24] {
        for line in rendered_header_lines(&app, width) {
            let trimmed = line.trim_end();
            assert!(
                !trimmed.ends_with('\u{00b7}'),
                "header line at width {width} ends with a dangling separator: {trimmed:?}"
            );
        }
    }
}

/// No header row may exceed the terminal width. ratatui's `Paragraph` does
/// not wrap -- it clips -- so an over-wide row silently loses its tail, and
/// the one-cell headroom the wrap pass reserves (`width - 1`) is what keeps
/// the last column free of half-drawn borders.
#[test]
fn header_rows_never_exceed_the_terminal_width() {
    let app = create_test_app();
    for width in [200u16, 160, 120, 100, 80, 60, 40, 24] {
        let (mut persistent, secondary) = build_header_sections(&app, width);
        persistent.extend(secondary);
        for line in &persistent {
            assert!(
                line.width() <= width as usize,
                "header row is {} cells at terminal width {width}",
                line.width()
            );
        }
    }
}

/// The separator used to stop at 120 columns, leaving a dead gap on wide
/// terminals that read as a rendering glitch rather than a divider.
#[test]
fn gradient_separator_spans_the_full_header_width() {
    for width in [40usize, 80, 120, 200, 320] {
        let line = build_gradient_separator(width);
        assert_eq!(
            line.width(),
            width,
            "separator must reach the right edge at width {width}"
        );
    }
}

#[test]
fn left_aligned_mode_keeps_secondary_header_left_aligned() {
    let mut app = create_test_app();
    app.set_centered(false);

    let lines = build_header_lines(&app, 80);
    let non_empty: Vec<&Line<'_>> = lines
        .iter()
        .filter(|line| !line.spans.iter().all(|span| span.content.trim().is_empty()))
        .collect();

    // The secondary header may legitimately be empty (no MCP servers, no
    // working dir); whatever renders must stay left aligned.
    assert!(
        non_empty
            .iter()
            .all(|line| line.alignment == Some(Alignment::Left)),
        "header detail lines should be left aligned: {non_empty:?}"
    );
    // Regression guard: the credential dot inventory and skills list no
    // longer clutter the header.
    let rendered = flatten(&lines);
    assert!(!rendered.contains("/login to add provider"), "{rendered}");
    assert!(!rendered.contains("skills:"), "{rendered}");
}

#[test]
fn combined_header_sections_match_individual_builders() {
    let app = create_test_app();
    let (persistent, secondary) = build_header_sections(&app, 80);

    assert_eq!(persistent, build_persistent_header(&app, 80));
    assert_eq!(secondary, build_header_lines(&app, 80));
}

#[test]
fn version_display_candidates_compact_for_narrow_width() {
    let rendered = choose_header_candidate(8, version_display_candidates());
    // Version-agnostic: at width 8 only the bare minor semver fits.
    assert_eq!(rendered, semver_minor());
}

/// The persistent header is deliberately compact: it carries the brand,
/// connection status, and active model, and nothing else. Version identity
/// moved to `/version` rather than costing two header lines on every frame.
/// This test pins that so a reintroduced `server:`/`client:` line is caught.
#[test]
fn persistent_header_omits_version_lines() {
    for server_version in [
        "v0.14.2-dev (old1234)",
        // The single-install case: server and client are byte-identical.
        crate::alphacode_build_meta::version(),
    ] {
        let mut app = create_test_app();
        app.set_remote_server_identity_for_tests(
            Some("blazing"),
            Some("🔥"),
            Some(server_version),
            Some("session_fox_1705012345678"),
        );
        for width in [12u16, 80, 120, 160] {
            let lines = rendered_header_lines(&app, width);
            assert!(
                !lines.iter().any(|line| line.contains("server:")),
                "server version must not occupy a header line (width {width}): {lines:?}"
            );
            assert!(
                !lines.iter().any(|line| line.contains("client:")),
                "client version must not occupy a header line (width {width}): {lines:?}"
            );
        }
    }
}

#[test]
fn persistent_header_local_mode_has_no_version_labels() {
    let app = create_test_app();
    let lines = rendered_header_lines(&app, 120);
    assert!(
        !lines.iter().any(|line| line.contains("server:")),
        "local mode should not render a server line: {lines:?}"
    );
    assert!(
        !lines
            .iter()
            .any(|line| line.contains("client:") && line.contains(" · v")),
        "local mode client line should not carry a version label: {lines:?}"
    );
}

/// The header's brand line reports the connection *transport* (the bare
/// `client`/`https/sse` status item), never version or session identity.
/// Version identity belongs to `/version`, and the session's pet name and
/// emoji stay out of the chrome entirely.
#[test]
fn persistent_header_brand_line_reports_transport_without_identity() {
    let mut app = create_test_app();
    app.set_remote_server_identity_for_tests(
        Some("blazing"),
        Some("🔥"),
        Some("v0.14.2-dev (old1234)"),
        Some("session_ram_1705012345678"),
    );
    app.set_connection_type_for_tests(Some("https/sse"));

    let lines = rendered_header_lines(&app, 120);
    let client_line = lines
        .iter()
        .find(|line| line.contains("client"))
        .unwrap_or_else(|| panic!("brand/status line should be present: {lines:?}"));

    assert!(
        !client_line.contains("Ram") && !client_line.contains('🐏'),
        "header must not show the session name or its emoji: {client_line}"
    );
    assert!(
        !client_line.contains("v0.14.2") && !client_line.contains("Blazing"),
        "header must not show version or server identity: {client_line}"
    );
}

#[test]
fn prettify_model_id_title_cases_unknown_models() {
    assert_eq!(prettify_model_id("claude-fable-5"), "Claude Fable 5");
    assert_eq!(prettify_model_id("grok-code-fast-1"), "Grok Code Fast 1");
    assert_eq!(prettify_model_id("kimi_k2"), "Kimi K2");
    assert_eq!(
        prettify_model_id("gemini-3-pro-preview"),
        "Gemini 3 Pro Preview"
    );
    assert_eq!(prettify_model_id("deepseek-chat"), "Deepseek Chat");
    assert_eq!(
        prettify_model_id("mistral-large-2411"),
        "Mistral Large 2411"
    );
    assert_eq!(prettify_model_id("o3-mini"), "O3 Mini");
    // Vowel-less short segments read as acronyms.
    assert_eq!(prettify_model_id("glm-4.6"), "GLM 4.6");
    assert_eq!(prettify_model_id("qwq-32b"), "QWQ 32B");
    // Parameter sizes are uppercased.
    assert_eq!(prettify_model_id("llama-3.3-70b"), "Llama 3.3 70B");
    assert_eq!(prettify_model_id("mixtral-8x7b"), "Mixtral 8X7B");
    // Long digit runs (snapshot dates) are dropped.
    assert_eq!(
        prettify_model_id("claude-fable-5-20260101"),
        "Claude Fable 5"
    );
    // Placeholders and slashed ids pass through untouched.
    assert_eq!(prettify_model_id("loading session…"), "loading session…");
    assert_eq!(
        prettify_model_id("deepseek/deepseek-chat"),
        "deepseek/deepseek-chat"
    );
    // Degenerate inputs survive.
    assert_eq!(prettify_model_id(""), "");
    assert_eq!(prettify_model_id("-"), "-");
}

#[test]
fn header_model_display_name_sweeps_real_model_catalog() {
    // End-to-end through shorten_model_name + format_model_name +
    // prettify_model_id, over the model ids alphacode actually routes.
    let cases = [
        // Anthropic
        ("claude-opus-4-5-20251101", "Claude 4.5 Opus"),
        ("claude-opus-4.6", "Claude 4.6 Opus"),
        ("claude-opus-4-8", "Claude 4.8 Opus"),
        ("claude-sonnet-4-5", "Claude 4.5 Sonnet"),
        ("claude-sonnet-4", "Claude 4 Sonnet"),
        ("claude-3-5-sonnet-latest", "Claude 3.5 Sonnet"),
        ("claude-haiku-4-5", "Claude 4.5 Haiku"),
        ("claude-fable-5", "Claude Fable 5"),
        // OpenAI
        ("gpt-5.2-codex", "GPT-5.2 Codex"),
        ("gpt-5.1-codex-max", "GPT-5.1 Codex Max"),
        ("gpt-5.3-codex-spark", "GPT-5.3 Codex Spark"),
        ("gpt-5-mini", "GPT-5 Mini"),
        ("gpt-5.1-chat-latest", "GPT-5.1 Chat Latest"),
        ("gpt-4o", "GPT-4o"),
        ("gpt-4o-mini", "GPT-4o Mini"),
        ("gpt-oss-120b", "GPT OSS 120B"),
        ("o3-mini", "O3 Mini"),
        ("o4-mini", "O4 Mini"),
        // Google
        ("gemini-3-pro-preview", "Gemini 3 Pro Preview"),
        ("gemini-2.5-flash", "Gemini 2.5 Flash"),
        // xAI / Moonshot / Zhipu / DeepSeek / Minimax
        ("grok-code-fast-1", "Grok Code Fast 1"),
        ("kimi-k2.5", "Kimi K2.5"),
        ("kimi-k2p5-turbo", "Kimi K2p5 Turbo"),
        ("glm-4.6", "GLM 4.6"),
        ("deepseek-v4-flash", "Deepseek V4 Flash"),
        ("minimax-m2.7", "Minimax M2.7"),
        // Meta / Mistral / Qwen / community
        ("llama-3.3-70b", "Llama 3.3 70B"),
        ("mixtral-8x7b", "Mixtral 8X7B"),
        ("devstral-medium-2507", "Devstral Medium 2507"),
        ("qwen3-coder-plus", "Qwen3 Coder Plus"),
        ("composer-1.5", "Composer 1.5"),
        ("llama-3.1-8b-instant", "Llama 3.1 8B Instant"),
    ];
    for (input, expected) in cases {
        assert_eq!(
            header_model_display_name(input, ""),
            expected,
            "model id {input:?}"
        );
    }

    // A `:free` tier tag is a billing marker, not part of the name. Leaving
    // it attached rendered Token Harbor's default model as
    // `Deepseek V4.1 Flash:free`.
    assert_eq!(
        header_model_display_name("deepseek-v4.1-flash:free", ""),
        "Deepseek V4.1 Flash"
    );

    // Slashed ids keep the provider label form.
    assert_eq!(
        header_model_display_name("deepseek/deepseek-chat", "OpenRouter"),
        "OpenRouter: Deepseek Chat"
    );
    // Placeholders pass through untouched.
    assert_eq!(
        header_model_display_name("loading session…", ""),
        "loading session…"
    );
    assert_eq!(header_model_display_name("connected", ""), "Connected");
}

#[test]
fn compact_version_label_strips_hash_suffix() {
    assert_eq!(
        compact_version_label("v0.25.19-dev (7e261bcc, dirty)"),
        "v0.25.19-dev"
    );
    assert_eq!(compact_version_label("v0.25.19 (abc1234)"), "v0.25.19");
    assert_eq!(compact_version_label(" v0.25.19 "), "v0.25.19");
}

#[test]
fn configured_auth_count_includes_non_model_auth_surfaces() {
    let auth = AuthStatus {
        alphacode: AuthState::Available,
        anthropic: ProviderAuth {
            state: AuthState::Expired,
            has_oauth: true,
            oauth_state: AuthState::Expired,
            has_api_key: false,
        },
        azure: AuthState::Available,
        google: AuthState::Available,
        ..AuthStatus::default()
    };

    assert_eq!(configured_auth_count(&auth), 4);
}

#[test]
fn header_provider_auth_tag_reports_active_credential_for_openai() {
    let _guard = crate::storage::lock_test_env();
    let prev = std::env::var_os("ALPHACODE_RUNTIME_PROVIDER");
    crate::alphacode_core::env::remove_var("ALPHACODE_RUNTIME_PROVIDER");
    let auth = AuthStatus {
        openai: AuthState::Available,
        openai_has_oauth: true,
        openai_has_api_key: true,
        ..AuthStatus::default()
    };

    // Auto mode prefers OAuth; the tag must report only the credential in
    // use (the auth inventory line carries the "both configured" detail).
    assert_eq!(
        header_provider_auth_tag("openai", &auth, ActiveCredentialOverrides::default()),
        "oauth"
    );
    if let Some(value) = prev {
        crate::alphacode_core::env::set_var("ALPHACODE_RUNTIME_PROVIDER", value);
    }
}

#[test]
fn header_provider_auth_tag_prefers_app_resolved_credential_over_env() {
    let _guard = crate::storage::lock_test_env();
    let prev = std::env::var_os("ALPHACODE_RUNTIME_PROVIDER");
    // The TUI client usually does not inherit ALPHACODE_RUNTIME_PROVIDER, so the
    // env heuristic would answer "oauth" here; the app's resolution must win.
    crate::alphacode_core::env::remove_var("ALPHACODE_RUNTIME_PROVIDER");
    let both = AuthStatus {
        anthropic: ProviderAuth {
            // `state` must be set alongside the credential booleans:
            // `build_auth_status_lines` filters `NotConfigured` providers out
            // and falls back to the full "no credentials" list (issue #654).
            state: AuthState::Available,
            has_oauth: true,
            oauth_state: AuthState::Available,
            has_api_key: true,
        },
        ..AuthStatus::default()
    };
    let overrides = ActiveCredentialOverrides {
        anthropic: Some(crate::alphacode_base::auth::ActiveCredential::ApiKey),
        openai: None,
    };
    assert_eq!(
        header_provider_auth_tag("anthropic", &both, overrides),
        "api-key"
    );
    let rendered = flatten(&build_auth_status_lines(&both, overrides));
    assert!(
        rendered.contains("anthropic(oauth+key*)"),
        "rendered: {rendered}"
    );

    if let Some(value) = prev {
        crate::alphacode_core::env::set_var("ALPHACODE_RUNTIME_PROVIDER", value);
    }
}

#[test]
fn header_provider_auth_tag_honors_runtime_selection_and_oauth_first() {
    let _guard = crate::storage::lock_test_env();
    let prev = std::env::var_os("ALPHACODE_RUNTIME_PROVIDER");

    let both = AuthStatus {
        anthropic: ProviderAuth {
            has_oauth: true,
            has_api_key: true,
            ..Default::default()
        },
        ..AuthStatus::default()
    };

    // Explicit API-key selection wins even when OAuth is available.
    crate::alphacode_core::env::set_var("ALPHACODE_RUNTIME_PROVIDER", "claude-api");
    assert_eq!(
        header_provider_auth_tag("anthropic", &both, ActiveCredentialOverrides::default()),
        "api-key"
    );

    // Explicit OAuth selection.
    crate::alphacode_core::env::set_var("ALPHACODE_RUNTIME_PROVIDER", "claude");
    assert_eq!(
        header_provider_auth_tag("anthropic", &both, ActiveCredentialOverrides::default()),
        "oauth"
    );

    // Auto (unset) prefers OAuth when both credentials are present.
    crate::alphacode_core::env::remove_var("ALPHACODE_RUNTIME_PROVIDER");
    assert_eq!(
        header_provider_auth_tag("anthropic", &both, ActiveCredentialOverrides::default()),
        "oauth"
    );

    // The "claude" display name resolves to the same Anthropic tagging.
    assert_eq!(
        header_provider_auth_tag("claude", &both, ActiveCredentialOverrides::default()),
        "oauth"
    );
    crate::alphacode_core::env::set_var("ALPHACODE_RUNTIME_PROVIDER", "claude-api");
    assert_eq!(
        header_provider_auth_tag("claude", &both, ActiveCredentialOverrides::default()),
        "api-key"
    );
    crate::alphacode_core::env::remove_var("ALPHACODE_RUNTIME_PROVIDER");

    // Auto falls back to the API key when no OAuth credential exists.
    let api_only = AuthStatus {
        anthropic: ProviderAuth {
            has_oauth: false,
            has_api_key: true,
            ..Default::default()
        },
        ..AuthStatus::default()
    };
    assert_eq!(
        header_provider_auth_tag("anthropic", &api_only, ActiveCredentialOverrides::default()),
        "api-key"
    );

    if let Some(value) = prev {
        crate::alphacode_core::env::set_var("ALPHACODE_RUNTIME_PROVIDER", value);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_RUNTIME_PROVIDER");
    }
}

#[test]
fn build_persistent_header_prefers_configured_model_during_remote_connect() {
    let _guard = crate::storage::lock_test_env();
    let prev_model = std::env::var_os("ALPHACODE_MODEL");
    let prev_provider = std::env::var_os("ALPHACODE_PROVIDER");
    crate::alphacode_core::env::set_var("ALPHACODE_MODEL", "gpt-5.4");
    crate::alphacode_core::env::set_var("ALPHACODE_PROVIDER", "openai");

    let app = crate::alphacode_tui::tui::app::App::new_for_remote(None);
    let rendered = flatten(&build_persistent_header(&app, 80));

    assert!(rendered.contains("GPT-5.4"));
    assert!(!rendered.contains("connecting to server…"));

    if let Some(prev_model) = prev_model {
        crate::alphacode_core::env::set_var("ALPHACODE_MODEL", prev_model);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_MODEL");
    }
    if let Some(prev_provider) = prev_provider {
        crate::alphacode_core::env::set_var("ALPHACODE_PROVIDER", prev_provider);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_PROVIDER");
    }
}

#[test]
fn build_header_lines_omits_placeholder_provider_label_when_unknown() {
    // Reads model/provider env-derived state: without the env lock, the
    // sibling test that sets ALPHACODE_MODEL=gpt-5.4 mid-flight leaks into this
    // render and the "loading session…" placeholder never appears. The
    // startup-phase label is also only rendered when no model hint is
    // known, so neutralize ALPHACODE_MODEL/ALPHACODE_PROVIDER for the duration
    // ("unknown" also suppresses the shared test home's config
    // default_model fallback, which another test may have persisted).
    let _guard = crate::storage::lock_test_env();
    let prev_model = std::env::var_os("ALPHACODE_MODEL");
    let prev_provider = std::env::var_os("ALPHACODE_PROVIDER");
    crate::alphacode_core::env::set_var("ALPHACODE_MODEL", "unknown");
    crate::alphacode_core::env::remove_var("ALPHACODE_PROVIDER");

    let mut app = crate::alphacode_tui::tui::app::App::new_for_remote(None);
    app.set_remote_startup_phase(
        crate::alphacode_tui::tui::app::RemoteStartupPhase::LoadingSession,
    );

    // The model line lives in the persistent header now; the startup phase
    // label renders there without a bogus "(unknown)" provider tag.
    let rendered = flatten(&build_persistent_header(&app, 80));

    if let Some(prev_model) = prev_model {
        crate::alphacode_core::env::set_var("ALPHACODE_MODEL", prev_model);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_MODEL");
    }
    if let Some(prev_provider) = prev_provider {
        crate::alphacode_core::env::set_var("ALPHACODE_PROVIDER", prev_provider);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_PROVIDER");
    }

    assert!(rendered.contains("loading session…"), "{rendered}");
    assert!(!rendered.contains("(unknown)"));
    assert!(!rendered.contains("(remote)"));
}

#[test]
fn build_header_lines_hides_secondary_placeholder_during_brief_connecting_phase() {
    // Same env sensitivity as the placeholder test above: ALPHACODE_MODEL /
    // ALPHACODE_PROVIDER mutations from sibling tests change what renders.
    let _guard = crate::storage::lock_test_env();
    let app = crate::alphacode_tui::tui::app::App::new_for_remote(None);

    let rendered = flatten(&build_header_lines(&app, 80));

    assert!(
        !rendered.contains("connecting to server…"),
        "brief connecting placeholder should not render the secondary detail line"
    );
    assert!(!rendered.contains("(remote)"));
}

#[test]
fn auth_status_lines_show_all_providers_with_state_dots() {
    let auth = AuthStatus {
        anthropic: ProviderAuth {
            state: AuthState::Expired,
            has_oauth: true,
            oauth_state: AuthState::Expired,
            has_api_key: false,
        },
        openai: AuthState::Available,
        openai_has_oauth: false,
        openai_has_api_key: true,
        ..AuthStatus::default()
    };

    let rendered = build_auth_status_lines(&auth, ActiveCredentialOverrides::default())
        .iter()
        .flat_map(|line| line.spans.iter())
        .map(|span| span.content.as_ref())
        .collect::<Vec<_>>()
        .join("\n");

    assert!(
        rendered.contains("anthropic(oauth)"),
        "rendered: {rendered}"
    );
    assert!(rendered.contains("openai(key)"), "rendered: {rendered}");
    // Providers the user has no credentials for stay out of the header.
    assert!(!rendered.contains("openrouter"), "rendered: {rendered}");
    assert!(!rendered.contains("copilot"), "rendered: {rendered}");
    assert!(!rendered.contains("○"), "rendered: {rendered}");
}

#[test]
fn auth_status_lines_list_all_providers_when_nothing_configured() {
    let lines =
        build_auth_status_lines(&AuthStatus::default(), ActiveCredentialOverrides::default());
    assert!(
        !lines.is_empty(),
        "all providers should be listed: {lines:?}"
    );
}

#[test]
fn auth_status_line_marks_active_credential_when_both_configured() {
    let _guard = crate::storage::lock_test_env();
    let prev = std::env::var_os("ALPHACODE_RUNTIME_PROVIDER");
    let auth = AuthStatus {
        anthropic: ProviderAuth {
            state: AuthState::Available,
            has_oauth: true,
            oauth_state: AuthState::Available,
            has_api_key: true,
        },
        ..AuthStatus::default()
    };

    let rendered_with = |runtime: Option<&str>| {
        match runtime {
            Some(value) => crate::alphacode_core::env::set_var("ALPHACODE_RUNTIME_PROVIDER", value),
            None => crate::alphacode_core::env::remove_var("ALPHACODE_RUNTIME_PROVIDER"),
        }
        flatten(&build_auth_status_lines(
            &auth,
            ActiveCredentialOverrides::default(),
        ))
    };

    // Auto prefers OAuth: the star must sit on oauth, matching the header
    // provider tag's active-route answer.
    let rendered = rendered_with(None);
    assert!(
        rendered.contains("anthropic(oauth*+key)"),
        "rendered: {rendered}"
    );

    // Pinning the API key moves the star, keeping both surfaces consistent.
    let rendered = rendered_with(Some("claude-api"));
    assert!(
        rendered.contains("anthropic(oauth+key*)"),
        "rendered: {rendered}"
    );

    match prev {
        Some(value) => crate::alphacode_core::env::set_var("ALPHACODE_RUNTIME_PROVIDER", value),
        None => crate::alphacode_core::env::remove_var("ALPHACODE_RUNTIME_PROVIDER"),
    }
}

#[test]
fn format_model_name_labels_slashed_models_with_active_provider() {
    // Regression for issue #329: a NVIDIA NIM model must be labeled with the
    // active provider's display name, not the fixed "OpenRouter" aggregator.
    assert_eq!(
        format_model_name("nvidia/nemotron-3-super-120b-a12b", "NVIDIA NIM"),
        "NVIDIA NIM: Nemotron 3 Super 120b A12b"
    );
    // The public aggregator still reads "OpenRouter".
    assert_eq!(
        format_model_name("anthropic/claude-sonnet-4", "OpenRouter"),
        "OpenRouter: Claude Sonnet 4"
    );
    // Keep the model visible while provider metadata is pending.
    assert_eq!(
        format_model_name("deepseek/deepseek-chat", ""),
        "Deepseek Chat"
    );
    // Non-slashed models are unaffected by the provider label.
    assert_eq!(
        format_model_name("claude-opus-4-6", "OpenRouter"),
        "Claude Opus"
    );
}

#[test]
fn alpha_banners_are_row_width_consistent_and_fit_in_priority_order() {
    for width in [40, 80, 120, 200] {
        let lines = build_alpha_banner(width);
        assert!(lines.iter().all(|line| line.width() <= width));
        // The soft edge strokes and luminous cyan face remain distinct.
        let colors: std::collections::HashSet<_> = lines
            .iter()
            .flat_map(|line| line.spans.iter().filter_map(|span| span.style.fg))
            .collect();
        assert!(colors.len() >= 3);
    }
    // The header draws the shared ladder, and every tier must stay
    // internally aligned so it cannot shear the header layout.
    for art in crate::alphacode_brand::WORDMARK_LADDER {
        let widths: Vec<usize> = art
            .iter()
            .map(|row| unicode_width::UnicodeWidthStr::width(*row))
            .collect();
        let first = widths[0];
        assert!(
            widths.iter().all(|w| *w == first),
            "banner rows must share one width: {widths:?} in {art:?}"
        );
    }

    // A wide terminal gets the real logo: the cyan block art, not a
    // single-row text substitute. This is the regression that made the
    // banner look absent -- the header had been routed through the
    // compact-only selector, so the art never rendered anywhere.
    let wide = build_alpha_banner(120);
    assert!(!wide.is_empty());
    assert_eq!(wide[0].alignment, Some(Alignment::Center));
    let wide_text = flatten(&wide);
    assert_eq!(
        wide.len(),
        crate::alphacode_brand::WORDMARK_BLOCK.len() + 1,
        "wide banner should be the block art plus a separator row: {wide_text}"
    );
    assert!(
        wide_text.contains(crate::alphacode_brand::WORDMARK_BLOCK[2].trim()),
        "wide banner should be the block-letter wordmark: {wide_text}"
    );

    // Just past the block art's 73 cells the next tier down is the compact
    // art, which is still multi-row.
    let medium = build_alpha_banner(70);
    assert_eq!(
        medium.len(),
        crate::alphacode_brand::WORDMARK_COMPACT.len() + 1,
        "a 66-cell header should fall to the compact art"
    );

    // A very narrow terminal falls back to the minimal wordmark rather
    // than rendering nothing.
    let narrow = build_alpha_banner(20);
    assert!(
        !narrow.is_empty(),
        "minimal banner should still fit at width 20"
    );
    let narrow_text = flatten(&narrow);
    assert!(
        narrow_text.to_lowercase().contains("alphacode"),
        "narrow banner should still spell out the brand: {narrow_text}"
    );

    // Absurdly narrow widths (even the minimal banner doesn't fit) fall
    // back to the plain gradient brand line instead of overflowing.
    let tiny = build_alpha_banner(5);
    assert!(tiny.is_empty(), "no banner should fit at width 5: {tiny:?}");
}

#[test]
fn brand_line_shows_wordmark_only_when_banner_is_absent() {
    let app = create_test_app();

    // The spaced wordmark does not contain the literal text "alphacode", so the
    // word count should be zero (the brand line only adds the wordmark
    // when the banner is absent).
    let wide_lines = build_persistent_header(&app, 120);
    let wide_text = flatten(&wide_lines);
    assert_eq!(
        wide_text.to_lowercase().matches("alphacode").count(),
        0,
        "wordmark should not appear as literal text when the banner fits: {wide_text}"
    );

    // Too narrow for any banner: the brand line must still spell out the
    // name so the header never goes blank.
    let narrow_lines = build_persistent_header(&app, 5);
    let narrow_text = flatten(&narrow_lines);
    // At 5 columns the brand line has a 4-cell budget, so the full name
    // cannot fit — it is truncated (`Alp...`) rather than dropped. Asserting
    // on the whole name made this test impossible to satisfy; the invariant
    // that matters is that the header is not blank and carries as much of
    // the brand as the width allows.
    assert!(
        !narrow_text.trim().is_empty(),
        "narrow header must not be blank: {narrow_text:?}"
    );
    // The line also carries the separator and version, so compare only the
    // leading alphanumeric run (the truncated brand) against the real name.
    let leading_brand: String = narrow_text
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_lowercase();
    assert!(
        !leading_brand.is_empty() && "alphacode".starts_with(&leading_brand),
        "narrow header should truncate the brand, not replace it: {narrow_text:?}"
    );
}
