//! Generic native.
use super::*;

// === Generic native-runtime doctor =========================================
//
// Claude and Antigravity each have a bespoke `run_*_native_e2e` driver above
// because their credential/catalog stories are unusual (OAuth-vs-API-key mode
// pinning for Claude; Google project resolution + thought-signature replay for
// Antigravity). The remaining native-runtime providers (OpenAI OAuth, Gemini
// Code Assist, Cursor, GitHub Copilot, AWS Bedrock) share the same shape:
// resolve a credential, fetch the live catalog through the production runtime,
// then run the shared wiring + API probes. `run_generic_native_e2e` drives all
// of them from a single [`NativeProviderSpec`] so adding a provider is a small,
// declarative change rather than a copy of the ~200-line driver.

/// The native-runtime providers driven by the generic doctor (everything except
/// Claude and Antigravity, which keep their bespoke drivers).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeProviderKind {
    OpenAi,
    Gemini,
    Cursor,
    Copilot,
    Bedrock,
    Alphacode,
    Azure,
}

impl NativeProviderKind {
    /// Map a normalized auth-provider id to a generic native kind, if any.
    pub fn from_normalized(provider_id: &str) -> Option<Self> {
        match provider_id {
            "openai" => Some(Self::OpenAi),
            "gemini" => Some(Self::Gemini),
            "cursor" => Some(Self::Cursor),
            "copilot" => Some(Self::Copilot),
            "bedrock" => Some(Self::Bedrock),
            "alphacode" => Some(Self::Alphacode),
            "azure-openai" => Some(Self::Azure),
            _ => None,
        }
    }

    pub(super) fn spec(self) -> NativeProviderSpec {
        match self {
            Self::OpenAi => NativeProviderSpec {
                provider_id: "openai",
                label: "OpenAI",
                contract: WiringContract {
                    api_method: "openai-oauth".to_string(),
                    route_provider: "OpenAI".to_string(),
                    expected_runtime: "openai",
                    expected_namespace: None,
                    switch_prefix: "openai-oauth:".to_string(),
                },
                auth_source: "OpenAI ChatGPT OAuth / API key via auth.json",
                auth_env_key: None,
                login_hint: "alphacode login --provider openai",
            },
            Self::Gemini => NativeProviderSpec {
                provider_id: "gemini",
                label: "Google Gemini",
                contract: WiringContract {
                    api_method: "code-assist-oauth".to_string(),
                    route_provider: "Gemini".to_string(),
                    expected_runtime: "gemini",
                    expected_namespace: None,
                    switch_prefix: "gemini:".to_string(),
                },
                auth_source: "Gemini Code Assist Google OAuth via gemini_oauth.json",
                auth_env_key: None,
                login_hint: "alphacode login --provider gemini",
            },
            Self::Cursor => NativeProviderSpec {
                provider_id: "cursor",
                label: "Cursor",
                contract: WiringContract {
                    api_method: "cursor".to_string(),
                    route_provider: "Cursor".to_string(),
                    expected_runtime: "cursor",
                    expected_namespace: None,
                    switch_prefix: "cursor:".to_string(),
                },
                auth_source: "Cursor API key / CLI session via auth.json",
                auth_env_key: Some("CURSOR_API_KEY"),
                login_hint: "alphacode login --provider cursor",
            },
            Self::Copilot => NativeProviderSpec {
                provider_id: "copilot",
                label: "GitHub Copilot",
                contract: WiringContract {
                    api_method: "copilot".to_string(),
                    route_provider: "Copilot".to_string(),
                    expected_runtime: "copilot",
                    expected_namespace: None,
                    switch_prefix: "copilot:".to_string(),
                },
                auth_source: "GitHub Copilot device-flow token via hosts.json",
                auth_env_key: None,
                login_hint: "alphacode login --provider copilot",
            },
            Self::Bedrock => NativeProviderSpec {
                provider_id: "bedrock",
                label: "AWS Bedrock",
                contract: WiringContract {
                    api_method: "bedrock".to_string(),
                    route_provider: "AWS Bedrock".to_string(),
                    expected_runtime: "bedrock",
                    expected_namespace: None,
                    switch_prefix: "bedrock:".to_string(),
                },
                auth_source: "AWS Bedrock API key / AWS credentials",
                auth_env_key: Some("AWS_BEARER_TOKEN_BEDROCK"),
                login_hint: "alphacode login --provider bedrock",
            },
            Self::Alphacode => NativeProviderSpec {
                provider_id: "alphacode",
                label: "AlphaCode Subscription",
                // The transport is OpenAI-compatible internally, but the public
                // route identity is the managed Alphacode subscription. Model
                // switches use a bare model id so they stay on that runtime.
                contract: WiringContract {
                    api_method:
                        crate::alphacode_base::subscription_catalog::ALPHACODE_ROUTE_API_METHOD
                            .to_string(),
                    route_provider:
                        crate::alphacode_base::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME
                            .to_string(),
                    expected_runtime: "alphacode",
                    expected_namespace: None,
                    switch_prefix: String::new(),
                },
                auth_source: "Alphacode subscription API key (ALPHACODE_API_KEY)",
                auth_env_key: Some("ALPHACODE_API_KEY"),
                login_hint: "alphacode login --provider alphacode",
            },
            Self::Azure => NativeProviderSpec {
                provider_id: "azure-openai",
                label: "Azure OpenAI",
                // Azure OpenAI reuses the OpenRouter transport (configured via
                // Azure env), so its routes carry the generic `openrouter`
                // api_method/label and switch with the `openrouter:` prefix while
                // keeping the `azure-openai` runtime identity.
                contract: WiringContract {
                    api_method: "openrouter".to_string(),
                    route_provider: "auto".to_string(),
                    expected_runtime: "azure-openai",
                    expected_namespace: None,
                    switch_prefix: "openrouter:".to_string(),
                },
                auth_source: "Azure OpenAI API key / Entra ID (AZURE_OPENAI_*)",
                auth_env_key: Some("AZURE_OPENAI_API_KEY"),
                login_hint: "alphacode login --provider azure",
            },
        }
    }

    /// Build the production runtime for this provider, pinned to no model yet.
    /// Returns an error only when the runtime cannot be constructed at all (e.g.
    /// Copilot with no credential file); model selection happens later.
    fn build_runtime(
        self,
    ) -> anyhow::Result<std::sync::Arc<dyn crate::alphacode_base::provider::Provider>> {
        use crate::alphacode_base::provider::Provider;
        use anyhow::Context as _;
        let runtime: std::sync::Arc<dyn Provider> = match self {
            Self::OpenAi => {
                let credentials = crate::alphacode_base::auth::codex::load_credentials()
                    .unwrap_or_else(|_| crate::alphacode_base::auth::codex::CodexCredentials {
                        access_token: String::new(),
                        refresh_token: String::new(),
                        id_token: None,
                        account_id: None,
                        expires_at: None,
                    });
                std::sync::Arc::new(
                    crate::alphacode_provider_openai_runtime::OpenAIProvider::new(credentials),
                )
            }
            Self::Gemini => {
                std::sync::Arc::new(crate::alphacode_provider_gemini_runtime::GeminiProvider::new())
            }
            Self::Cursor => std::sync::Arc::new(
                crate::alphacode_provider_cursor_runtime::CursorCliProvider::new(),
            ),
            Self::Copilot => {
                // `new()` requires a loadable GitHub token; fall back to an empty
                // token so the offline tier can still construct the runtime for
                // its static catalog. Live tiers resolve the real credential
                // separately and fail with a clear message if it is missing.
                //
                // Disable the startup prefetch grace window: the runtime's
                // `complete` blocks on `wait_for_init`, which is only released by
                // `detect_tier_and_set_default` (run from `prefetch_models`). With
                // the default grace window the doctor's immediate prefetch returns
                // early without marking init done, so the live probes would hang.
                crate::alphacode_base::env::set_var(
                    "ALPHACODE_COPILOT_PREFETCH_STARTUP_GRACE_MS",
                    "0",
                );
                let runtime = match crate::alphacode_provider_copilot_runtime::CopilotApiProvider::new() {
                    Ok(runtime) => runtime,
                    Err(_) => crate::alphacode_provider_copilot_runtime::CopilotApiProvider::new_with_token(
                        String::new(),
                    ),
                };
                std::sync::Arc::new(runtime)
            }
            Self::Bedrock => std::sync::Arc::new(
                crate::alphacode_base::provider::bedrock::BedrockProvider::new(),
            ),
            Self::Alphacode => std::sync::Arc::new(
                crate::alphacode_base::provider::alphacode::AlphacodeProvider::new(),
            ),
            Self::Azure => {
                // Azure OpenAI is the OpenRouter transport configured via Azure
                // env; apply that env (endpoint/key/header wiring) before building
                // so the runtime points at the user's Azure deployment.
                crate::alphacode_base::auth::azure::apply_runtime_env()
                    .context("apply Azure OpenAI runtime env")?;
                let runtime =
                    crate::alphacode_provider_openrouter_runtime::OpenRouterProvider::new()
                        .context("construct Azure OpenAI (OpenRouter transport) runtime")?;
                // Azure exposes a single user-configured deployment rather than a
                // live catalog; pin the runtime to it so the catalog/picker
                // checks have a model to assert.
                if let Some(model) = crate::alphacode_base::auth::azure::load_model() {
                    let _ = runtime.set_model(&model);
                }
                std::sync::Arc::new(runtime)
            }
        };
        Ok(runtime)
    }

    /// Resolve (best-effort) the live credential the runtime would use, returning
    /// a short non-secret descriptor for the credential check detail. Errors are
    /// surfaced to fail the `auth_credential_loaded` checkpoint.
    async fn resolve_credential(self) -> anyhow::Result<String> {
        use anyhow::Context as _;
        match self {
            Self::OpenAi => {
                let credentials = crate::alphacode_base::auth::codex::load_credentials()
                    .context("load OpenAI credentials (run `alphacode login --provider openai`)")?;
                if credentials.access_token.trim().is_empty() {
                    anyhow::bail!("resolved an empty OpenAI access token");
                }
                Ok("OpenAI credential resolved".to_string())
            }
            Self::Gemini => {
                let tokens = crate::alphacode_base::auth::gemini::load_or_refresh_tokens()
                    .await
                    .context("load Gemini OAuth tokens")?;
                if tokens.access_token.trim().is_empty() {
                    anyhow::bail!("resolved an empty Gemini access token");
                }
                Ok("Gemini Code Assist OAuth credential resolved".to_string())
            }
            Self::Cursor => {
                let key = crate::alphacode_base::auth::cursor::load_api_key()
                    .context("load Cursor credential (run `alphacode login --provider cursor`)")?;
                if key.trim().is_empty() {
                    anyhow::bail!("resolved an empty Cursor credential");
                }
                Ok("Cursor credential resolved".to_string())
            }
            Self::Copilot => {
                let token = crate::alphacode_base::auth::copilot::load_github_token().context(
                    "load GitHub Copilot token (run `alphacode login --provider copilot`)",
                )?;
                if token.trim().is_empty() {
                    anyhow::bail!("resolved an empty GitHub Copilot token");
                }
                Ok("GitHub Copilot token resolved".to_string())
            }
            Self::Bedrock => {
                if !crate::alphacode_base::provider::bedrock::BedrockProvider::has_credentials() {
                    anyhow::bail!(
                        "no AWS Bedrock credentials found (set AWS_BEARER_TOKEN_BEDROCK, AWS_PROFILE, \
                         or AWS_ACCESS_KEY_ID/AWS_SECRET_ACCESS_KEY)"
                    );
                }
                Ok("AWS Bedrock credential resolved".to_string())
            }
            Self::Alphacode => {
                if !crate::alphacode_base::subscription_catalog::has_credentials() {
                    anyhow::bail!(
                        "no Alphacode subscription credential found (set ALPHACODE_API_KEY or run \
                         `alphacode login --provider alphacode`)"
                    );
                }
                Ok("Alphacode subscription credential resolved".to_string())
            }
            Self::Azure => {
                if !crate::alphacode_base::auth::azure::has_configuration() {
                    anyhow::bail!(
                        "Azure OpenAI is not fully configured (need AZURE_OPENAI_ENDPOINT plus an \
                         API key or Entra ID); run `alphacode login --provider azure`"
                    );
                }
                Ok(format!(
                    "Azure OpenAI configured ({})",
                    crate::alphacode_base::auth::azure::method_detail()
                ))
            }
        }
    }

    /// Pick the cheapest sensible model from a catalog for a smoke run, by
    /// provider-specific heuristics. Returns `None` to let the caller fall back
    /// to the runtime default.
    fn cheapest_model(self, catalog: &[String]) -> Option<String> {
        let usable = |m: &&String| {
            let t = m.trim();
            !t.is_empty() && t != "default" && !t.contains("[1m]")
        };
        // Prefer cheaper "mini"/"flash"/"haiku"/"fast" tiers when present.
        let cheap_markers: &[&str] = match self {
            Self::OpenAi => &["mini", "nano"],
            Self::Gemini => &["flash"],
            Self::Cursor => &["composer", "fast", "mini"],
            Self::Copilot => &["mini", "haiku", "flash", "fast"],
            Self::Bedrock => &["haiku", "micro", "lite", "mini", "flash"],
            Self::Alphacode => &["mini", "flash", "haiku", "lite", "nano"],
            Self::Azure => &["mini", "nano", "flash", "haiku"],
        };
        for marker in cheap_markers {
            if let Some(model) = catalog
                .iter()
                .filter(usable)
                .find(|m| m.to_ascii_lowercase().contains(marker))
            {
                return Some(model.clone());
            }
        }
        catalog.iter().find(usable).cloned()
    }
}

/// Declarative description of a generic native provider's doctor wiring.
pub(super) struct NativeProviderSpec {
    /// Canonical, normalized provider id (also the ledger/report id).
    pub(super) provider_id: &'static str,
    /// Human display label for messages and the report.
    pub(super) label: &'static str,
    /// alphacode-side routing/activation contract for the wiring checkpoints.
    pub(super) contract: WiringContract,
    /// Non-secret description of the credential source for the ledger.
    pub(super) auth_source: &'static str,
    /// Env var to associate with the credential (for `non_secret`), if any.
    pub(super) auth_env_key: Option<&'static str>,
    /// `alphacode login` hint surfaced when the credential cannot be resolved.
    pub(super) login_hint: &'static str,
}

/// Run the strict provider/model diagnostic for a generic native-runtime
/// provider (OpenAI, Gemini, Cursor, Copilot, Bedrock).
///
/// Drives the production runtime end to end: credential resolution, the live
/// model catalog (via the runtime's own `prefetch_models`), the shared
/// auth-lifecycle wiring checks, and (on the full tier) live non-streaming,
/// streaming, and tool-call probes through the exact code path a real session
/// uses. Records the same strict checkpoints so the coverage ledger can promote
/// the provider to READY.
pub async fn run_generic_native_e2e(
    kind: NativeProviderKind,
    requested_model: Option<&str>,
    tier: DoctorTier,
) -> anyhow::Result<DoctorReport> {
    let spec = kind.spec();
    let provider_id = spec.provider_id.to_string();
    let provider_label = spec.label.to_string();
    let auth = || LiveVerificationAuth::non_secret(spec.auth_source, spec.auth_env_key);
    let mut checks: Vec<DoctorCheck> = Vec::new();

    // --- Stage 1: credential resolution ---
    if tier.requires_api_key() {
        match kind.resolve_credential().await {
            Ok(detail) => checks.push(DoctorCheck::passed(
                checkpoints::AUTH_CREDENTIAL_LOADED,
                label_for(checkpoints::AUTH_CREDENTIAL_LOADED),
                detail,
            )),
            Err(error) => {
                checks.push(DoctorCheck::failed(
                    checkpoints::AUTH_CREDENTIAL_LOADED,
                    label_for(checkpoints::AUTH_CREDENTIAL_LOADED),
                    format!("{error}. Run `{}` to sign in.", spec.login_hint),
                ));
                return Ok(finish_report(
                    provider_id,
                    provider_label,
                    requested_model.unwrap_or("").to_string(),
                    tier,
                    checks,
                    DoctorSpend::default(),
                    auth(),
                ));
            }
        }
    } else {
        checks.push(DoctorCheck::skipped(
            checkpoints::AUTH_CREDENTIAL_LOADED,
            label_for(checkpoints::AUTH_CREDENTIAL_LOADED),
            "offline tier: no credential required".to_string(),
        ));
    }

    // Build the production runtime (cheap; no blocking network in any ctor).
    let runtime = match kind.build_runtime() {
        Ok(runtime) => runtime,
        Err(error) => {
            checks.push(DoctorCheck::failed(
                checkpoints::AUTH_CREDENTIAL_LOADED,
                label_for(checkpoints::AUTH_CREDENTIAL_LOADED),
                format!("could not construct the {} runtime: {error}", spec.label),
            ));
            return Ok(finish_report(
                provider_id,
                provider_label,
                requested_model.unwrap_or("").to_string(),
                tier,
                checks,
                DoctorSpend::default(),
                auth(),
            ));
        }
    };

    // --- Stage 2: live model catalog (or static for offline) ---
    let catalog_models: Vec<String> = if tier.requires_api_key() {
        match runtime.prefetch_models().await {
            Ok(()) => {
                let models = runtime.available_models_display();
                if models.is_empty() {
                    checks.push(DoctorCheck::failed(
                        checkpoints::MODEL_CATALOG_LIVE_ENDPOINT,
                        label_for(checkpoints::MODEL_CATALOG_LIVE_ENDPOINT),
                        format!("live {} catalog returned no models", spec.label),
                    ));
                    return Ok(finish_report(
                        provider_id,
                        provider_label,
                        requested_model.unwrap_or("").to_string(),
                        tier,
                        checks,
                        DoctorSpend::default(),
                        auth(),
                    ));
                }
                checks.push(DoctorCheck::passed(
                    checkpoints::MODEL_CATALOG_LIVE_ENDPOINT,
                    label_for(checkpoints::MODEL_CATALOG_LIVE_ENDPOINT),
                    format!("{} live model(s) available", models.len()),
                ));
                models
            }
            Err(error) => {
                checks.push(DoctorCheck::failed(
                    checkpoints::MODEL_CATALOG_LIVE_ENDPOINT,
                    label_for(checkpoints::MODEL_CATALOG_LIVE_ENDPOINT),
                    format_error_chain(&error),
                ));
                return Ok(finish_report(
                    provider_id,
                    provider_label,
                    requested_model.unwrap_or("").to_string(),
                    tier,
                    checks,
                    DoctorSpend::default(),
                    auth(),
                ));
            }
        }
    } else {
        checks.push(DoctorCheck::skipped(
            checkpoints::MODEL_CATALOG_LIVE_ENDPOINT,
            label_for(checkpoints::MODEL_CATALOG_LIVE_ENDPOINT),
            format!(
                "offline tier: using known {} model ids (no network)",
                spec.label
            ),
        ));
        runtime.available_models_display()
    };

    // Pick the model under test.
    let default_model = runtime.model();
    let selected = match requested_model.map(str::trim).filter(|m| !m.is_empty()) {
        Some(model) => {
            if tier.requires_api_key() && !catalog_models.iter().any(|m| m == model) {
                checks.push(DoctorCheck::failed(
                    checkpoints::MODEL_CATALOG_LIVE_ENDPOINT,
                    label_for(checkpoints::MODEL_CATALOG_LIVE_ENDPOINT),
                    format!(
                        "requested model `{model}` is not in the live catalog ({} model(s): {})",
                        catalog_models.len(),
                        truncate_list(&catalog_models)
                    ),
                ));
                return Ok(finish_report(
                    provider_id,
                    provider_label,
                    model.to_string(),
                    tier,
                    checks,
                    DoctorSpend::default(),
                    auth(),
                ));
            }
            model.to_string()
        }
        None => kind
            .cheapest_model(&catalog_models)
            .or_else(|| {
                catalog_models
                    .iter()
                    .find(|m| **m == default_model)
                    .cloned()
            })
            .or_else(|| catalog_models.first().cloned())
            .unwrap_or(default_model),
    };

    // --- Stage 3: auth-lifecycle wiring (catalog reload, picker, fallback, switch) ---
    run_wiring_checks_for_contract(
        spec.provider_id,
        &spec.contract,
        &selected,
        &catalog_models,
        &mut checks,
    );

    // --- Stage 4: API-dependent checkpoints (live native runtime) ---
    let mut spend = DoctorSpend::default();
    if tier == DoctorTier::Full {
        // Pin the model before running the live probes so the runtime uses it.
        if let Err(error) = runtime.set_model(&selected) {
            for checkpoint in API_DEPENDENT_CHECKPOINTS {
                checks.push(DoctorCheck::failed(
                    checkpoint,
                    label_for(checkpoint),
                    format!("could not select model `{selected}`: {error}"),
                ));
            }
        } else {
            run_generic_native_api_checks(
                runtime.as_ref(),
                &selected,
                spec.label,
                &mut checks,
                &mut spend,
            )
            .await;
        }
    } else {
        for checkpoint in API_DEPENDENT_CHECKPOINTS {
            checks.push(DoctorCheck::skipped(
                checkpoint,
                label_for(checkpoint),
                format!(
                    "{} tier: requires --tier full (spends balance)",
                    tier.as_str()
                ),
            ));
        }
    }

    Ok(finish_report(
        provider_id,
        provider_label,
        selected,
        tier,
        checks,
        spend,
        auth(),
    ))
}

/// Drive the three generic live native probes and fold their results into the
/// six API-dependent checkpoints, mirroring [`run_native_claude_api_checks`].
pub(super) async fn run_generic_native_api_checks(
    provider: &dyn crate::alphacode_base::provider::Provider,
    selected: &str,
    label: &str,
    checks: &mut Vec<DoctorCheck>,
    spend: &mut DoctorSpend,
) {
    // Non-streaming completion.
    match run_live_native_provider_smoke(provider, selected, label).await {
        Ok(stage) => {
            spend.accumulate(stage.evidence.get("usage"), stage.evidence.get("cost"));
            checks.push(DoctorCheck::passed(
                checkpoints::NON_STREAMING_CHAT_COMPLETION,
                label_for(checkpoints::NON_STREAMING_CHAT_COMPLETION),
                "received expected completion".to_string(),
            ));
        }
        Err(error) => checks.push(DoctorCheck::failed(
            checkpoints::NON_STREAMING_CHAT_COMPLETION,
            label_for(checkpoints::NON_STREAMING_CHAT_COMPLETION),
            format_error_chain(&error),
        )),
    }

    // Streaming completion.
    match run_live_native_provider_stream_smoke(provider, selected, label).await {
        Ok(stage) => {
            spend.accumulate(stage.evidence.get("usage"), stage.evidence.get("cost"));
            checks.push(DoctorCheck::passed(
                checkpoints::STREAMING_CHAT_COMPLETION,
                label_for(checkpoints::STREAMING_CHAT_COMPLETION),
                "received expected streamed completion".to_string(),
            ));
        }
        Err(error) => checks.push(DoctorCheck::failed(
            checkpoints::STREAMING_CHAT_COMPLETION,
            label_for(checkpoints::STREAMING_CHAT_COMPLETION),
            format_error_chain(&error),
        )),
    }

    // Tool call + derived execution/result/smoke checkpoints (one round-trip).
    match run_live_native_provider_tool_smoke(provider, selected, label).await {
        Ok(stage) => {
            spend.accumulate(stage.evidence.get("usage"), stage.evidence.get("cost"));
            let detail = tool_stage_detail(&stage);
            for checkpoint in [
                checkpoints::TOOL_CALL_PARSE,
                checkpoints::TOOL_EXECUTION_LOOP,
                checkpoints::TOOL_RESULT_FOLLOWUP,
                checkpoints::REAL_ALPHACODE_TOOL_SMOKE,
            ] {
                checks.push(DoctorCheck::passed(
                    checkpoint,
                    label_for(checkpoint),
                    detail.clone(),
                ));
            }
        }
        Err(error) => {
            for checkpoint in [
                checkpoints::TOOL_CALL_PARSE,
                checkpoints::TOOL_EXECUTION_LOOP,
                checkpoints::TOOL_RESULT_FOLLOWUP,
                checkpoints::REAL_ALPHACODE_TOOL_SMOKE,
            ] {
                checks.push(DoctorCheck::failed(
                    checkpoint,
                    label_for(checkpoint),
                    format_error_chain(&error),
                ));
            }
        }
    }

    // Reasoning capability (observe-only; never gates readiness).
    push_reasoning_check(
        run_live_native_provider_reasoning_smoke(provider, selected, label).await,
        checks,
        spend,
    );
}
