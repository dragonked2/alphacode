//! Provider strict end-to-end diagnostic runner.
//!
//! This powers `alphacode provider-doctor`: it walks the same strict provider/model
//! checkpoints that the coverage ledger tracks, but as a user-facing diagnostic
//! so anyone can answer "why is my provider/model or model picker broken?".
//!
//! Three tiers trade off safety vs. coverage:
//! - [`DoctorTier::Offline`]: no API key, no network, no spend. Validates alphacode's
//!   own wiring (catalog reload, picker rendering, fallback labeling, model-switch
//!   routing, auth-lifecycle transcript) against a synthetic catalog.
//! - [`DoctorTier::Catalog`]: needs a key, ~no spend. Everything in offline plus the
//!   live `GET /models` fetch (validates the key, the endpoint, and that the model
//!   exists in the live catalog).
//! - [`DoctorTier::Full`]: needs a key, spends balance. Everything in catalog plus a
//!   non-streaming completion, a streaming completion, and a tool-call loop.
//!
//! Only the [`DoctorTier::Full`] tier can earn strict coverage; the lighter tiers
//! intentionally record the API-dependent checkpoints as skipped so nothing is
//! over-credited in the ledger.

use crate::alphacode_base::auth::lifecycle::{
    AuthActivationRequest, activate_auth_change, validate_catalog_invariants,
};
use crate::alphacode_base::protocol::{AuthChanged, CatalogNamespace, RuntimeProviderKey};
use crate::alphacode_base::provider::ModelRoute;
use crate::alphacode_base::provider_catalog::OpenAiCompatibleProfile;
use crate::alphacode_provider_doctor::live_provider_probes::{
    fetch_live_openai_compatible_models, run_live_antigravity_native_reasoning_smoke,
    run_live_antigravity_native_smoke, run_live_antigravity_native_stream_smoke,
    run_live_antigravity_native_tool_smoke, run_live_claude_native_reasoning_smoke,
    run_live_claude_native_smoke, run_live_claude_native_stream_smoke,
    run_live_claude_native_tool_smoke, run_live_native_provider_reasoning_smoke,
    run_live_native_provider_smoke, run_live_native_provider_stream_smoke,
    run_live_native_provider_tool_smoke, run_live_openai_compatible_smoke,
    run_live_openai_compatible_stream_smoke, run_live_openai_compatible_tool_smoke,
};
use crate::live_tests::{
    self, LiveVerificationAuth, LiveVerificationEvent, LiveVerificationResult,
    LiveVerificationStage, LiveVerificationStageStatus, checkpoints,
};

/// How much of the strict pipeline to exercise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoctorTier {
    /// No key, no network, no spend. Validates alphacode-side wiring only.
    Offline,
    /// Needs a key, negligible spend. Adds the live model catalog fetch.
    Catalog,
    /// Needs a key, spends balance. Adds chat, streaming, and tool-call checkpoints.
    Full,
}

impl DoctorTier {
    pub fn requires_api_key(self) -> bool {
        !matches!(self, DoctorTier::Offline)
    }

    pub fn spends_balance(self) -> bool {
        matches!(self, DoctorTier::Full)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            DoctorTier::Offline => "offline",
            DoctorTier::Catalog => "catalog",
            DoctorTier::Full => "full",
        }
    }
}

impl std::str::FromStr for DoctorTier {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "offline" => Ok(DoctorTier::Offline),
            "catalog" => Ok(DoctorTier::Catalog),
            "full" => Ok(DoctorTier::Full),
            other => Err(format!(
                "unknown tier `{other}` (expected offline, catalog, or full)"
            )),
        }
    }
}

/// One checkpoint result in a doctor run.
#[derive(Clone, Debug)]
pub struct DoctorCheck {
    pub checkpoint: &'static str,
    pub label: &'static str,
    pub status: LiveVerificationStageStatus,
    /// Human-readable detail (failure reason, evidence summary, or skip reason).
    pub detail: String,
}

impl DoctorCheck {
    fn passed(checkpoint: &'static str, label: &'static str, detail: impl Into<String>) -> Self {
        Self {
            checkpoint,
            label,
            status: LiveVerificationStageStatus::Passed,
            detail: detail.into(),
        }
    }

    fn failed(checkpoint: &'static str, label: &'static str, detail: impl Into<String>) -> Self {
        Self {
            checkpoint,
            label,
            status: LiveVerificationStageStatus::Failed,
            detail: detail.into(),
        }
    }

    fn skipped(checkpoint: &'static str, label: &'static str, detail: impl Into<String>) -> Self {
        Self {
            checkpoint,
            label,
            status: LiveVerificationStageStatus::Skipped,
            detail: detail.into(),
        }
    }

    pub fn is_failure(&self) -> bool {
        matches!(
            self.status,
            LiveVerificationStageStatus::Failed | LiveVerificationStageStatus::Blocked
        )
    }
}

/// The complete result of a doctor run for one provider/model.
#[derive(Clone, Debug)]
pub struct DoctorReport {
    pub provider_id: String,
    pub provider_label: String,
    pub model: String,
    pub tier: DoctorTier,
    pub checks: Vec<DoctorCheck>,
    /// True when every required checkpoint for the chosen tier passed.
    pub tier_passed: bool,
    /// True when every strict checkpoint passed (only possible on the full tier).
    pub strict_passed: bool,
    /// Token/cost spend incurred by this run's billable API calls.
    pub spend: DoctorSpend,
}

/// Tokens and (when the provider reports it) dollar cost spent by a doctor run.
///
/// Aggregated across every billable call in the run (non-streaming chat,
/// streaming chat, and the tool-call round-trip on the `full` tier). Lighter
/// tiers leave this empty/zeroed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DoctorSpend {
    /// Number of billable API calls made.
    pub billable_calls: usize,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    /// Sum of provider-reported `cost` (USD), when present. `None` if no call
    /// reported a cost field.
    pub reported_cost_usd: Option<f64>,
    /// True when at least one billable call reported a token count.
    pub has_token_data: bool,
}

impl DoctorSpend {
    /// Fold one API response's `usage`/`cost` JSON into the running total.
    fn accumulate(&mut self, usage: Option<&serde_json::Value>, cost: Option<&serde_json::Value>) {
        self.billable_calls += 1;
        if let Some(usage) = usage {
            let prompt = usage
                .get("prompt_tokens")
                .or_else(|| usage.get("input_tokens"))
                .and_then(serde_json::Value::as_u64);
            let completion = usage
                .get("completion_tokens")
                .or_else(|| usage.get("output_tokens"))
                .and_then(serde_json::Value::as_u64);
            let total = usage
                .get("total_tokens")
                .and_then(serde_json::Value::as_u64)
                .or_else(|| match (prompt, completion) {
                    (Some(p), Some(c)) => Some(p + c),
                    _ => None,
                });
            if let Some(prompt) = prompt {
                self.prompt_tokens += prompt;
                self.has_token_data = true;
            }
            if let Some(completion) = completion {
                self.completion_tokens += completion;
                self.has_token_data = true;
            }
            if let Some(total) = total {
                self.total_tokens += total;
                self.has_token_data = true;
            }
        }
        if let Some(cost) = cost.and_then(serde_json::Value::as_f64) {
            *self.reported_cost_usd.get_or_insert(0.0) += cost;
        }
    }

    /// Serialize for persistence into the ledger event metadata.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "billable_calls": self.billable_calls,
            "prompt_tokens": self.prompt_tokens,
            "completion_tokens": self.completion_tokens,
            "total_tokens": self.total_tokens,
            "reported_cost_usd": self.reported_cost_usd,
            "has_token_data": self.has_token_data,
        })
    }

    /// One-line, human-readable spend summary for the doctor output.
    pub fn human_summary(&self) -> String {
        if self.billable_calls == 0 {
            return "no billable API calls (no balance spent)".to_string();
        }
        let calls = format!(
            "{} billable API call{}",
            self.billable_calls,
            if self.billable_calls == 1 { "" } else { "s" }
        );
        let tokens = if self.has_token_data {
            format!(
                ", {} tokens ({} in + {} out)",
                self.total_tokens, self.prompt_tokens, self.completion_tokens
            )
        } else {
            ", token usage not reported by provider".to_string()
        };
        let cost = match self.reported_cost_usd {
            Some(cost) => format!(", provider-reported cost ${cost:.6}"),
            None => ", cost not reported by provider".to_string(),
        };
        format!("{calls}{tokens}{cost}")
    }
}

impl DoctorReport {
    pub fn first_failure(&self) -> Option<&DoctorCheck> {
        self.checks.iter().find(|check| check.is_failure())
    }
}

const FULL_PIPELINE_LABELS: &[(&str, &str)] = &[
    (checkpoints::AUTH_CREDENTIAL_LOADED, "Credential loaded"),
    (
        checkpoints::MODEL_CATALOG_LIVE_ENDPOINT,
        "Live model catalog endpoint",
    ),
    (
        checkpoints::CATALOG_HOT_RELOAD_CURRENT_SESSION,
        "Catalog hot reload in current session",
    ),
    (checkpoints::PICKER_LIVE_MODELS, "Picker shows live models"),
    (
        checkpoints::PICKER_FALLBACK_LABELING,
        "Picker fallback labeling",
    ),
    (checkpoints::MODEL_SWITCH_ROUTE, "Model switch route"),
    (
        checkpoints::NON_STREAMING_CHAT_COMPLETION,
        "Non-streaming chat completion",
    ),
    (
        checkpoints::STREAMING_CHAT_COMPLETION,
        "Streaming chat completion",
    ),
    (checkpoints::TOOL_CALL_PARSE, "Tool-call parse"),
    (checkpoints::TOOL_EXECUTION_LOOP, "Tool execution loop"),
    (checkpoints::TOOL_RESULT_FOLLOWUP, "Tool-result followup"),
    (
        checkpoints::REAL_ALPHACODE_TOOL_SMOKE,
        "Real Alphacode tool smoke",
    ),
    (checkpoints::REASONING_CAPABILITY, "Reasoning capability"),
];

fn label_for(checkpoint: &str) -> &'static str {
    FULL_PIPELINE_LABELS
        .iter()
        .find(|(id, _)| *id == checkpoint)
        .map(|(_, label)| *label)
        .unwrap_or("Checkpoint")
}

/// Human-readable detail for a passed tool-smoke stage, surfacing whether the
/// multi-call thought-signature replay phase was exercised. The native tool
/// smoke records `multi_tool_replay` as `verified` (a two-`functionCall`
/// history was replayed and accepted, the shape that reproduces the
/// "missing a thought_signature ... position N" 400) or `skipped` (the model
/// declined a second tool call). Surfacing it keeps the coverage observable in
/// the doctor report instead of collapsing to a generic pass string.
fn tool_stage_detail(stage: &crate::live_tests::LiveVerificationStage) -> String {
    let multi = match stage
        .evidence
        .get("multi_tool_replay")
        .and_then(|value| value.as_str())
    {
        Some("verified") => "multi-call signature replay verified",
        Some("skipped") => "multi-call signature replay skipped (no 2nd tool call)",
        _ => "",
    };
    let parallel = match stage
        .evidence
        .get("parallel_tool_calls")
        .and_then(|value| value.as_str())
    {
        Some("verified") => "parallel tool calls verified",
        Some("skipped") => "parallel tool calls skipped (single call)",
        _ => "",
    };
    let mut detail = "tool call parsed and executed".to_string();
    for part in [multi, parallel] {
        if !part.is_empty() {
            detail.push_str("; ");
            detail.push_str(part);
        }
    }
    detail
}

/// Human-readable detail for a passed reasoning-capability stage. The stage
/// records `reasoning_capability` as `streamed` (visible reasoning text),
/// `opaque` (no text but a reasoning signal: thought signature, reasoning item,
/// or reasoning tokens), or `none` (neither). All three are passes; `opaque` and
/// `none` are legitimate because providers like Gemini-3 and OpenAI hide their
/// reasoning. Surfacing the classification keeps the observation visible in the
/// doctor report.
fn reasoning_stage_detail(stage: &crate::live_tests::LiveVerificationStage) -> String {
    match stage
        .evidence
        .get("reasoning_capability")
        .and_then(|value| value.as_str())
    {
        Some("streamed") => "reasoning streamed (visible thinking text)".to_string(),
        Some("opaque") => {
            "reasoning hidden but signaled (opaque: thought signature / reasoning item)".to_string()
        }
        Some("none") => "no reasoning signal observed (model hides or skips reasoning)".to_string(),
        _ => "reasoning turn completed".to_string(),
    }
}

/// Fold a reasoning-capability probe result into a [`DoctorCheck`], honoring the
/// observe-only contract.
///
/// A clean turn records a passed checkpoint carrying the `streamed`/`opaque`/
/// `none` classification (all three are passes; hiding reasoning is legitimate).
/// A probe *error* (network, or a turn that did not complete with a coherent
/// answer) is recorded as **skipped**, never failed: this checkpoint must never
/// flip a provider to "not user-ready", and it is not part of the strict
/// coverage ladder, so an observational miss should not fail the tier. The
/// broader chat/streaming checkpoints already guard turn completion.
fn push_reasoning_check(
    result: anyhow::Result<LiveVerificationStage>,
    checks: &mut Vec<DoctorCheck>,
    spend: &mut DoctorSpend,
) {
    match result {
        Ok(stage) => {
            spend.accumulate(stage.evidence.get("usage"), stage.evidence.get("cost"));
            let detail = reasoning_stage_detail(&stage);
            checks.push(DoctorCheck::passed(
                checkpoints::REASONING_CAPABILITY,
                label_for(checkpoints::REASONING_CAPABILITY),
                detail,
            ));
        }
        Err(error) => checks.push(DoctorCheck::skipped(
            checkpoints::REASONING_CAPABILITY,
            label_for(checkpoints::REASONING_CAPABILITY),
            format!(
                "observe-only reasoning probe did not complete: {}",
                format_error_chain(&error)
            ),
        )),
    }
}

/// Checkpoints that require a real API response and are therefore skipped on the
/// offline/catalog tiers.
const API_DEPENDENT_CHECKPOINTS: &[&str] = &[
    checkpoints::NON_STREAMING_CHAT_COMPLETION,
    checkpoints::STREAMING_CHAT_COMPLETION,
    checkpoints::TOOL_CALL_PARSE,
    checkpoints::TOOL_EXECUTION_LOOP,
    checkpoints::TOOL_RESULT_FOLLOWUP,
    checkpoints::REAL_ALPHACODE_TOOL_SMOKE,
    checkpoints::REASONING_CAPABILITY,
];

/// Run the strict provider/model diagnostic.
///
/// `api_key` may be `None` when `tier == DoctorTier::Offline` or the endpoint is
/// keyless (`requires_api_key == false`, e.g. LM Studio, Ollama, or a local
/// OpenAI-compatible base).
pub async fn run_provider_e2e(
    profile: OpenAiCompatibleProfile,
    api_key: Option<&str>,
    requested_model: Option<&str>,
    tier: DoctorTier,
) -> anyhow::Result<DoctorReport> {
    let resolved =
        crate::alphacode_base::provider_catalog::resolve_openai_compatible_profile(profile);
    let provider_id = profile.id.to_string();
    let provider_label = profile.display_name.to_string();
    let mut checks: Vec<DoctorCheck> = Vec::new();

    let has_api_key = !api_key.map(str::trim).unwrap_or("").is_empty();
    if tier.requires_api_key() && resolved.requires_api_key && !has_api_key {
        anyhow::bail!(
            "tier `{}` requires an API key for provider `{}` but none was supplied",
            tier.as_str(),
            provider_id
        );
    }

    // --- Stage 1: credential loaded ---
    match api_key.map(str::trim).filter(|key| !key.is_empty()) {
        Some(_) => checks.push(DoctorCheck::passed(
            checkpoints::AUTH_CREDENTIAL_LOADED,
            label_for(checkpoints::AUTH_CREDENTIAL_LOADED),
            format!("Loaded credential from {}", resolved.api_key_env),
        )),
        None if tier.requires_api_key() => checks.push(DoctorCheck::passed(
            checkpoints::AUTH_CREDENTIAL_LOADED,
            label_for(checkpoints::AUTH_CREDENTIAL_LOADED),
            "Keyless endpoint: no credential required".to_string(),
        )),
        None => checks.push(DoctorCheck::skipped(
            checkpoints::AUTH_CREDENTIAL_LOADED,
            label_for(checkpoints::AUTH_CREDENTIAL_LOADED),
            "offline tier: no credential required".to_string(),
        )),
    }

    // --- Stage 2: live model catalog (or synthetic for offline) ---
    let catalog_models: Vec<String> = if tier.requires_api_key() {
        match fetch_live_openai_compatible_models(profile, api_key.unwrap_or_default()).await {
            Ok(models) => {
                checks.push(DoctorCheck::passed(
                    checkpoints::MODEL_CATALOG_LIVE_ENDPOINT,
                    label_for(checkpoints::MODEL_CATALOG_LIVE_ENDPOINT),
                    format!("{} live model(s) returned", models.len()),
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
                    compat_auth(api_key, &resolved.api_key_env, &resolved.env_file),
                ));
            }
        }
    } else {
        // Offline tier: synthesize a small catalog so we can still validate wiring.
        checks.push(DoctorCheck::skipped(
            checkpoints::MODEL_CATALOG_LIVE_ENDPOINT,
            label_for(checkpoints::MODEL_CATALOG_LIVE_ENDPOINT),
            "offline tier: using synthetic catalog (no network)".to_string(),
        ));
        let default_model =
            crate::alphacode_provider_metadata::route_cloak::default_model_for(&profile)
                .unwrap_or_else(|| "fixture-model".to_string());
        vec![
            default_model,
            format!("{}-alternate-fixture-model", profile.id),
        ]
    };

    // Pick the model under test.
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
                    compat_auth(api_key, &resolved.api_key_env, &resolved.env_file),
                ));
            }
            model.to_string()
        }
        None => crate::alphacode_provider_metadata::route_cloak::default_model_for(&profile)
            .filter(|default| catalog_models.iter().any(|m| m == default))
            .or_else(|| catalog_models.first().cloned())
            .unwrap_or_else(|| "fixture-model".to_string()),
    };

    // --- Stage 3: auth-lifecycle wiring (catalog reload, picker, fallback, switch) ---
    run_wiring_checks(profile, &selected, &catalog_models, &mut checks);

    // --- Stage 4: API-dependent checkpoints ---
    let mut spend = DoctorSpend::default();
    if tier == DoctorTier::Full {
        run_full_api_checks(
            profile,
            api_key.unwrap_or_default(),
            &selected,
            &mut checks,
            &mut spend,
        )
        .await;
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
        compat_auth(api_key, &resolved.api_key_env, &resolved.env_file),
    ))
}

/// The native-runtime providers this doctor can drive directly (i.e. providers
/// whose live path is not OpenAI-compatible and so cannot be exercised by
/// [`run_provider_e2e`]). Today this is the Claude OAuth/subscription provider,
/// the Antigravity (Google OAuth Cloud Code) provider, and the generic
/// native-runtime providers (OpenAI, Gemini, Cursor, Copilot, Bedrock).
///
/// The predicate itself lives in `crate::alphacode_base::auth::doctor` so base-internal
/// code (`live_tests` roster annotation) can call it without depending on this
/// crate; `native_provider_roster_matches_base_predicate` below keeps it in
/// sync with [`NativeProviderKind`].
pub use crate::alphacode_base::auth::doctor::native_doctor_supports_provider;

/// The alphacode-side wiring a given compat profile is expected to activate.
///
/// Most OpenAI-compatible profiles route through the generic
/// `openai-compatible` runtime with a per-profile catalog namespace and an
/// `openai-compatible:<id>` api_method. A few profile ids deliberately collide
/// with native login providers (`anthropic-api`→Anthropic, `openai-api`→OpenAI)
/// and alphacode remaps them to their native runtimes. The doctor must assert the
/// *native* wiring for those, not the generic compat contract, or the routing
/// checkpoints fail even though the live API works.
struct WiringContract {
    /// The api_method string the live-catalog routes should carry.
    api_method: String,
    /// The provider display name to stamp on synthesized routes.
    route_provider: String,
    /// `expected_runtime` for the AuthChanged activation.
    expected_runtime: &'static str,
    /// `expected_catalog_namespace` for the AuthChanged activation, if any.
    expected_namespace: Option<String>,
    /// The `provider:` prefix a model-switch request must produce. An empty
    /// prefix means the runtime deliberately expects the bare model id.
    switch_prefix: String,
}

fn wiring_contract(profile: OpenAiCompatibleProfile) -> WiringContract {
    match crate::alphacode_base::auth::lifecycle::normalized_auth_provider_id(Some(profile.id)) {
        Some("claude-api") => WiringContract {
            api_method: "claude-api".to_string(),
            route_provider: "Anthropic".to_string(),
            expected_runtime: "claude-api",
            expected_namespace: None,
            switch_prefix: "claude-api:".to_string(),
        },
        Some("openai-api") => WiringContract {
            api_method: "openai-api".to_string(),
            route_provider: "OpenAI".to_string(),
            expected_runtime: "openai-api",
            expected_namespace: None,
            switch_prefix: "openai-api:".to_string(),
        },
        _ => WiringContract {
            api_method: format!("openai-compatible:{}", profile.id),
            route_provider: profile.display_name.to_string(),
            expected_runtime: "openai-compatible",
            expected_namespace: Some(profile.id.to_string()),
            switch_prefix: format!("{}:", profile.id),
        },
    }
}

fn run_wiring_checks(
    profile: OpenAiCompatibleProfile,
    selected: &str,
    catalog_models: &[String],
    checks: &mut Vec<DoctorCheck>,
) {
    run_wiring_checks_for_contract(
        profile.id,
        &wiring_contract(profile),
        selected,
        catalog_models,
        checks,
    );
}

/// Shared wiring-checkpoint driver used by both the OpenAI-compatible doctor and
/// the native Claude doctor. Builds the live-catalog routes a provider would
/// surface after auth, then exercises the production auth-activation +
/// catalog-invariant + model-switch logic against them.
fn run_wiring_checks_for_contract(
    auth_provider_id: &str,
    contract: &WiringContract,
    selected: &str,
    catalog_models: &[String],
    checks: &mut Vec<DoctorCheck>,
) {
    let api_method = contract.api_method.clone();
    let catalog_routes: Vec<ModelRoute> = catalog_models
        .iter()
        .map(|model| ModelRoute {
            model: model.clone(),
            provider: contract.route_provider.clone(),
            api_method: api_method.clone(),
            available: true,
            detail: "live-catalog route".to_string(),
            cheapness: None,
        })
        .collect();

    let auth = AuthChanged {
        provider: crate::alphacode_base::protocol::AuthProviderId::new(auth_provider_id),
        credential_source: None,
        auth_method: None,
        expected_runtime: Some(RuntimeProviderKey::new(contract.expected_runtime)),
        expected_catalog_namespace: contract
            .expected_namespace
            .as_deref()
            .map(CatalogNamespace::new),
    };
    let activation = activate_auth_change(&AuthActivationRequest::new(None, Some(auth)));

    // Provider-matched, available routes are what the picker would surface.
    let provider_entries: Vec<String> = catalog_routes
        .iter()
        .filter(|route| {
            route.available
                && (route.api_method.eq_ignore_ascii_case(&api_method)
                    || route.api_method.eq_ignore_ascii_case(auth_provider_id))
        })
        .map(|route| route.model.clone())
        .collect();

    let catalog_report = validate_catalog_invariants(&activation, Some(selected), &catalog_routes);

    // Catalog hot reload.
    if catalog_report.ok() {
        checks.push(DoctorCheck::passed(
            checkpoints::CATALOG_HOT_RELOAD_CURRENT_SESSION,
            label_for(checkpoints::CATALOG_HOT_RELOAD_CURRENT_SESSION),
            format!("{} catalog route(s) reloaded", catalog_routes.len()),
        ));
    } else {
        checks.push(DoctorCheck::failed(
            checkpoints::CATALOG_HOT_RELOAD_CURRENT_SESSION,
            label_for(checkpoints::CATALOG_HOT_RELOAD_CURRENT_SESSION),
            catalog_report
                .warning_message()
                .unwrap_or_else(|| "catalog hot-reload invariant failed".to_string()),
        ));
    }

    // Picker shows live models.
    if provider_entries.is_empty() {
        checks.push(DoctorCheck::failed(
            checkpoints::PICKER_LIVE_MODELS,
            label_for(checkpoints::PICKER_LIVE_MODELS),
            "picker had no provider entries after auth".to_string(),
        ));
    } else if provider_entries.iter().any(|entry| entry == selected) {
        checks.push(DoctorCheck::passed(
            checkpoints::PICKER_LIVE_MODELS,
            label_for(checkpoints::PICKER_LIVE_MODELS),
            format!(
                "{} model(s) in picker, selected `{selected}`",
                provider_entries.len()
            ),
        ));
    } else {
        checks.push(DoctorCheck::failed(
            checkpoints::PICKER_LIVE_MODELS,
            label_for(checkpoints::PICKER_LIVE_MODELS),
            format!("selected model `{selected}` not present in picker entries"),
        ));
    }

    // Picker fallback labeling: every provider-matched route must be live-catalog
    // backed, never a static fallback.
    let matching_routes: Vec<&ModelRoute> = catalog_routes
        .iter()
        .filter(|route| route.available && route.provider == contract.route_provider)
        .collect();
    let from_live_catalog = matching_routes
        .iter()
        .all(|route| route.detail.contains("live-catalog"));
    let has_static_fallback = matching_routes.iter().any(|route| {
        route
            .detail
            .to_ascii_lowercase()
            .contains("static fallback")
    });
    if matching_routes.is_empty() {
        checks.push(DoctorCheck::failed(
            checkpoints::PICKER_FALLBACK_LABELING,
            label_for(checkpoints::PICKER_FALLBACK_LABELING),
            "no provider-matched catalog routes to label".to_string(),
        ));
    } else if from_live_catalog && !has_static_fallback {
        checks.push(DoctorCheck::passed(
            checkpoints::PICKER_FALLBACK_LABELING,
            label_for(checkpoints::PICKER_FALLBACK_LABELING),
            "all routes backed by live catalog (no static fallback)".to_string(),
        ));
    } else {
        checks.push(DoctorCheck::failed(
            checkpoints::PICKER_FALLBACK_LABELING,
            label_for(checkpoints::PICKER_FALLBACK_LABELING),
            "found static-fallback routes where live-catalog routes were expected".to_string(),
        ));
    }

    // Model switch route: switching to another model must produce a provider-explicit
    // request routed through this provider's api method.
    let switch_target = provider_entries
        .iter()
        .find(|model| model.as_str() != selected)
        .or_else(|| provider_entries.first());
    match switch_target {
        Some(target) => {
            let request = activation.model_switch_request("mock-auth", target);
            let request_ok = if contract.switch_prefix.is_empty() {
                request == target.as_str()
            } else {
                request.starts_with(&contract.switch_prefix)
            };
            if request_ok {
                checks.push(DoctorCheck::passed(
                    checkpoints::MODEL_SWITCH_ROUTE,
                    label_for(checkpoints::MODEL_SWITCH_ROUTE),
                    format!("switch request `{request}` routed via `{api_method}`"),
                ));
            } else {
                checks.push(DoctorCheck::failed(
                    checkpoints::MODEL_SWITCH_ROUTE,
                    label_for(checkpoints::MODEL_SWITCH_ROUTE),
                    format!(
                        "model switch produced unexpected request `{request}` (expected {}model id)",
                        if contract.switch_prefix.is_empty() {
                            "bare "
                        } else {
                            contract.switch_prefix.as_str()
                        }
                    ),
                ));
            }
        }
        None => checks.push(DoctorCheck::failed(
            checkpoints::MODEL_SWITCH_ROUTE,
            label_for(checkpoints::MODEL_SWITCH_ROUTE),
            "no switch target available from picker entries".to_string(),
        )),
    }
}

async fn run_full_api_checks(
    profile: OpenAiCompatibleProfile,
    api_key: &str,
    selected: &str,
    checks: &mut Vec<DoctorCheck>,
    spend: &mut DoctorSpend,
) {
    // Non-streaming completion.
    match run_live_openai_compatible_smoke(profile, api_key, selected).await {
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
    match run_live_openai_compatible_stream_smoke(profile, api_key, selected).await {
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
    match run_live_openai_compatible_tool_smoke(profile, api_key, selected).await {
        Ok(stage) => {
            spend.accumulate(stage.evidence.get("usage"), stage.evidence.get("cost"));
            for checkpoint in [
                checkpoints::TOOL_CALL_PARSE,
                checkpoints::TOOL_EXECUTION_LOOP,
                checkpoints::TOOL_RESULT_FOLLOWUP,
                checkpoints::REAL_ALPHACODE_TOOL_SMOKE,
            ] {
                checks.push(DoctorCheck::passed(
                    checkpoint,
                    label_for(checkpoint),
                    "tool call parsed and executed".to_string(),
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
}

#[allow(clippy::too_many_arguments)]
fn finish_report(
    provider_id: String,
    provider_label: String,
    model: String,
    tier: DoctorTier,
    checks: Vec<DoctorCheck>,
    spend: DoctorSpend,
    auth: LiveVerificationAuth,
) -> DoctorReport {
    // A tier passes when none of its non-skipped checks failed.
    let tier_passed = !checks.iter().any(|check| check.is_failure());
    // Strict passes only on the full tier with every strict checkpoint passed.
    let strict_passed = tier == DoctorTier::Full
        && live_tests::strict_provider_model_coverage_checkpoint_ids().all(|checkpoint| {
            checks.iter().any(|check| {
                check.checkpoint == checkpoint
                    && check.status == LiveVerificationStageStatus::Passed
            })
        });

    record_event(
        &provider_id,
        &provider_label,
        &model,
        tier,
        &checks,
        &spend,
        auth,
        strict_passed || tier_passed,
    );

    DoctorReport {
        provider_id,
        provider_label,
        model,
        tier,
        checks,
        tier_passed,
        strict_passed,
        spend,
    }
}

/// Build the [`LiveVerificationAuth`] for an OpenAI-compatible doctor run from a
/// resolved env-var key (or mark it offline when no key is present).
fn compat_auth(api_key: Option<&str>, api_key_env: &str, env_file: &str) -> LiveVerificationAuth {
    match api_key {
        Some(key) if !key.trim().is_empty() => LiveVerificationAuth::from_secret(
            format!("{api_key_env} via {env_file}"),
            Some(api_key_env),
            key,
        ),
        _ => LiveVerificationAuth::non_secret("provider-doctor (offline)", Some(api_key_env)),
    }
}

#[allow(clippy::too_many_arguments)]
fn record_event(
    provider_id: &str,
    provider_label: &str,
    model: &str,
    tier: DoctorTier,
    checks: &[DoctorCheck],
    spend: &DoctorSpend,
    auth: LiveVerificationAuth,
    overall_passed: bool,
) {
    let mut stages: Vec<LiveVerificationStage> = Vec::new();
    let mut expected: Vec<&'static str> = Vec::new();
    let mut capabilities: Vec<&'static str> = Vec::new();
    for check in checks {
        expected.push(check.checkpoint);
        let stage = match check.status {
            LiveVerificationStageStatus::Passed => {
                capabilities.push(check.checkpoint);
                LiveVerificationStage::passed(check.checkpoint)
                    .with_evidence("detail", serde_json::json!(check.detail))
            }
            LiveVerificationStageStatus::Failed => {
                LiveVerificationStage::failed(check.checkpoint, check.detail.clone())
            }
            LiveVerificationStageStatus::Skipped => {
                LiveVerificationStage::skipped(check.checkpoint, check.detail.clone())
            }
            LiveVerificationStageStatus::Blocked => {
                LiveVerificationStage::blocked(check.checkpoint, check.detail.clone())
            }
            LiveVerificationStageStatus::NotRun => {
                LiveVerificationStage::not_run(check.checkpoint, check.detail.clone())
            }
        };
        stages.push(stage);
    }

    let result = if overall_passed {
        LiveVerificationResult::Passed
    } else {
        LiveVerificationResult::Failed
    };

    let mut event = LiveVerificationEvent::new(
        "provider_doctor_strict_e2e",
        provider_id,
        provider_label,
        auth,
        result,
    )
    .with_expected_checkpoints(expected)
    .with_capabilities(capabilities)
    .with_stages(stages)
    .with_metadata("doctor_tier", serde_json::json!(tier.as_str()))
    .with_metadata(
        "checkpoint_taxonomy_version",
        serde_json::json!(live_tests::CHECKPOINT_TAXONOMY_VERSION),
    )
    .with_metadata("spend", spend.to_json());
    if !model.trim().is_empty() {
        event = event.with_model(model.to_string());
    }
    if let Err(error) = live_tests::append_event(&event) {
        eprintln!("provider-doctor: failed to record live verification event: {error}");
    }
}

fn truncate_list(models: &[String]) -> String {
    let shown: Vec<&str> = models.iter().take(8).map(String::as_str).collect();
    let mut out = shown.join(", ");
    if models.len() > shown.len() {
        out.push_str(&format!(", +{} more", models.len() - shown.len()));
    }
    out
}

/// Render an `anyhow::Error` as its full cause chain (`outer: cause: root`).
///
/// The doctor wraps probe failures with high-level context (e.g. "open native
/// provider stream"), so `format_error_chain(&error)` alone shows only that outer label
/// and hides the actionable root cause (the live HTTP/JSON error). Joining the
/// chain surfaces the real reason a checkpoint failed in the report and ledger.
fn format_error_chain(error: &anyhow::Error) -> String {
    let mut parts: Vec<String> = Vec::new();
    for cause in error.chain() {
        let message = cause.to_string();
        // Skip empty or exact-duplicate adjacent frames so the chain stays tight.
        if message.trim().is_empty() {
            continue;
        }
        if parts.last().map(String::as_str) == Some(message.as_str()) {
            continue;
        }
        parts.push(message);
    }
    if parts.is_empty() {
        error.to_string()
    } else {
        parts.join(": ")
    }
}

#[cfg(test)]
#[path = "provider_e2e/tests.rs"]
mod tests;

#[path = "provider_e2e/native_providers.rs"]
mod native_providers;
pub use native_providers::run_antigravity_native_e2e;
pub use native_providers::run_claude_native_e2e;

#[path = "provider_e2e/generic_native.rs"]
mod generic_native;
pub use generic_native::NativeProviderKind;
pub use generic_native::run_generic_native_e2e;

#[cfg(test)]
use native_providers::native_antigravity_wiring_contract;

#[cfg(test)]
pub(crate) use native_providers::native_antigravity_auth;

#[cfg(test)]
pub(crate) use native_providers::cheapest_antigravity_model;
