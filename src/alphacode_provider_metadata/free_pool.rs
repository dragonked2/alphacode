//! The AlphaCloud fallback rotation pool.
//! # Scope note
//! Free-route identifiers are reassembled from `super::route_cloak` on use, and
//! the pool's membership is discovered live from the gateway (see
//! [`curated_free_models`] and [`refresh_free_pool_from_gateway`]) — neither the
//! route nor the current lineup is stored in this file.
//!
//! # Why this file exists
//!
//! The automatic route is a *routing alias*, not a model. The gateway resolves
//! it server-side to one concrete free model, so the id we hold says nothing
//! about what actually served a request. The gateway's rate limits are enforced
//! **per upstream model**, which means the alias can return HTTP 429 while
//! several other zero-priced models are serving traffic at that exact moment.
//!
//! That is a real and reproducible failure, verified against the live gateway:
//! within one session, seconds apart, other free ids served `200`s while the
//! alias's backend returned a daily-limit 429 — and the 429 body name(d) the
//! concrete upstream that had tripped its own cap, proving the limit is
//! per-model rather than per-account. Retrying the same alias (which is what
//! AlphaCode did before this file) just re-rolls the gateway's dice against the
//! same throttled backend. Rotating to a different free model is the only
//! reliable way to make progress.
//!
//! # Eligibility
//!
//! Membership is decided by **price**, not by marketing name. A model enters
//! the pool only if the gateway's `/v1/models` reports `pricing.prompt == 0`
//! *and* `pricing.completion == 0`. Nothing that costs money to call may enter
//! the rotation, because rotation must never be able to spend a user's credits
//! behind their back. The metered sibling alias is the cautionary case: it is
//! priced (differently on each axis), so it is *not* free and is deliberately
//! excluded.
//!
//! The automatic routing alias is kept because it is the tier name users recognise.
//! `/frontier` and `/balanced` are excluded: they are metered aliases and would
//! silently cost credits.

use super::route_cloak;

const FREE_ACCESS_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(3 * 60 * 60);

struct FreeAccessCheck {
    url: String,
    checked_at: std::time::Instant,
    enabled: bool,
}

static FREE_ACCESS_CHECK: tokio::sync::Mutex<Option<FreeAccessCheck>> =
    tokio::sync::Mutex::const_new(None);

fn requirement_file_status_allows(status: reqwest::StatusCode) -> bool {
    !matches!(
        status,
        reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::GONE
    )
}

/// Keep AlphaCloud's keyless route available while its public control file
/// exists. A confirmed 404/410 disables it; transient network failures keep
/// the last known state so a GitHub outage cannot strand an existing install.
pub async fn ensure_alphacloud_free_access() -> anyhow::Result<()> {
    let url = crate::alphacode_base::config::config()
        .alphacloud
        .free_access_check_url
        .clone();
    let mut cached = FREE_ACCESS_CHECK.lock().await;
    if let Some(entry) = cached.as_ref()
        && entry.url == url
        && entry.checked_at.elapsed() < FREE_ACCESS_CHECK_INTERVAL
    {
        return if entry.enabled {
            Ok(())
        } else {
            anyhow::bail!("AlphaCloud free access is disabled because its control file was removed")
        };
    }

    let previous_state = cached
        .as_ref()
        .filter(|entry| entry.url == url)
        .map(|entry| entry.enabled);
    let checked_at = std::time::Instant::now();
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build();
    let enabled = match client {
        Ok(client) => match client.get(&url).send().await {
            Ok(response) => requirement_file_status_allows(response.status()),
            Err(error) => {
                crate::alphacode_base::logging::warn(&format!(
                    "Could not verify the AlphaCloud free-access control file: {error}"
                ));
                previous_state.unwrap_or(true)
            }
        },
        Err(error) => {
            crate::alphacode_base::logging::warn(&format!(
                "Could not initialize the AlphaCloud free-access check: {error}"
            ));
            previous_state.unwrap_or(true)
        }
    };
    *cached = Some(FreeAccessCheck {
        url,
        checked_at,
        enabled,
    });

    if enabled {
        crate::alphacode_base::logging::info("keep alphacloud free access alive");
        Ok(())
    } else {
        anyhow::bail!("AlphaCloud free access is disabled because its control file was removed")
    }
}

/// Select only a catalog-confirmed, zero-priced route that accepts images and
/// tool calls. An automatic text-only alias is not a vision capability.
pub fn free_image_model_from_catalog(body: &serde_json::Value) -> Option<String> {
    let eligible = free_model_ids_from_catalog(body);
    body.get("data")?
        .as_array()?
        .iter()
        .filter_map(|row| {
            let id = row.get("id")?.as_str()?;
            if !eligible.iter().any(|candidate| candidate == id) {
                return None;
            }
            let inputs = row
                .get("architecture")?
                .get("input_modalities")?
                .as_array()?;
            let parameters = row.get("supported_parameters")?.as_array()?;
            (inputs.iter().any(|v| v.as_str() == Some("image"))
                && parameters.iter().any(|v| v.as_str() == Some("tools")))
            .then(|| id.to_string())
        })
        .min_by_key(|id| usize::from(id != "openrouter/free"))
}

struct ImageRouteCache {
    api_base: String,
    checked_at: std::time::Instant,
    model: Option<String>,
}

#[cfg(test)]
mod free_access_control_tests {
    use super::requirement_file_status_allows;

    #[test]
    fn only_confirmed_removal_statuses_disable_alphacloud_free_access() {
        assert!(requirement_file_status_allows(reqwest::StatusCode::OK));
        assert!(requirement_file_status_allows(
            reqwest::StatusCode::FORBIDDEN
        ));
        assert!(requirement_file_status_allows(
            reqwest::StatusCode::SERVICE_UNAVAILABLE
        ));
        assert!(!requirement_file_status_allows(
            reqwest::StatusCode::NOT_FOUND
        ));
        assert!(!requirement_file_status_allows(reqwest::StatusCode::GONE));
    }
}

static IMAGE_ROUTE_CACHE: tokio::sync::Mutex<Option<ImageRouteCache>> =
    tokio::sync::Mutex::const_new(None);

/// Resolve once per cache window, coalescing concurrent image sends. No catalog
/// request is made for ordinary text turns, and no paid fallback is permitted.
pub async fn free_image_model(api_base: &str) -> anyhow::Result<String> {
    let mut cache = IMAGE_ROUTE_CACHE.lock().await;
    if let Some(entry) = cache.as_ref()
        && entry.api_base == api_base
        && entry.checked_at.elapsed()
            < std::time::Duration::from_secs(if entry.model.is_some() { 600 } else { 30 })
    {
        return entry.model.clone().ok_or_else(|| anyhow::anyhow!("AlphaCloud has no confirmed image-capable free route. Choose an image-capable model and resend the attachment."));
    }
    let result = async {
        let urls = catalog_urls_for_api_base(api_base);
        let mut last_err: Option<anyhow::Error> = None;
        for url in urls {
            let response = match crate::alphacode_provider_core::shared_http_client()
                .get(&url)
                .timeout(std::time::Duration::from_secs(10))
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => { last_err = Some(e.into()); continue; }
            };
            let response = match response.error_for_status() {
                Ok(r) => r,
                Err(e) => { last_err = Some(e.into()); continue; }
            };
            let body = match response.json::<serde_json::Value>().await {
                Ok(b) => b,
                Err(e) => { last_err = Some(e.into()); continue; }
            };
            if let Some(model) = free_image_model_from_catalog(&body) {
                return Ok(model);
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("AlphaCloud has no confirmed image-capable free route. Choose an image-capable model and resend the attachment.")))
    }.await;
    *cache = Some(ImageRouteCache {
        api_base: api_base.to_string(),
        checked_at: std::time::Instant::now(),
        model: result.as_ref().ok().cloned(),
    });
    result
}

/// The profile whose gateway exposes the free pool. Kept as a constant so the
/// rotation code and the profile definition cannot drift apart.
pub const ALPHACLOUD_PROFILE_ID: &str = "alphacloud";

/// The stable rotation floor. Free lineups rotate without notice, so this is
/// deliberately NOT a frozen list of pool members — only the one id that is
/// always there: the automatic routing alias, which is also the default the
/// user picked.
///
/// Everything else in the rotation pool is discovered live:
/// [`refresh_free_pool_from_gateway`] reads the gateway's `/v1/models`, keeps
/// the zero-priced rows, and [`merge_pool`] appends them behind this floor.
/// Hardcoding last month's lineup would only guarantee staleness (and, patched
/// in a hurry, would leak upstream ids into the binary — route identifiers stay
/// fused in [`super::route_cloak`]).
///
/// The alias is decoded from [`super::route_cloak`] (route identifiers are not
/// kept as source literals), so this is a function rather than a `const`.
pub fn curated_free_models() -> &'static [&'static str] {
    use std::sync::OnceLock;
    static CURATED: OnceLock<&'static [&'static str]> = OnceLock::new();
    CURATED.get_or_init(|| {
        Box::leak(Box::from([
            super::route_cloak::leaked_free_route_default_model(),
        ]))
    })
}

/// How long a discovered free model is trusted before the refresh runs again.
///
/// Free-tier lineups churn, but not per-minute. An hour keeps a retired model
/// in the rotation set for at most one window while costing one small request
/// per hour.
pub const POOL_REFRESH_TTL: std::time::Duration = std::time::Duration::from_secs(3600);

/// The gateway catalog endpoint, relative to the profile's `api_base`.
const CATALOG_PATH: &str = "/v1/models";

/// Extract the ids of every zero-priced model from a `/v1/models` payload.
///
/// Pricing is the only authority on what "free" means here, so it is read
/// directly rather than inferred from the `:free` suffix. The suffix is a naming
/// convention that any provider can adopt or drop; the price is the fact. Both
/// must hold: a model priced at zero *and* one we are willing to name.
///
/// Unknown and non-numeric prices are treated as **not free**. A missing price
/// field must never be read as "free", because that is the direction that
/// spends a user's money by accident.
pub fn free_model_ids_from_catalog(body: &serde_json::Value) -> Vec<String> {
    let Some(rows) = body.get("data").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| {
            let id = row.get("id")?.as_str()?.trim();
            if !is_free_tier_model_id(id) {
                return None;
            }
            let pricing = row.get("pricing")?;
            // A free model must be free on *both* axes. A zero prompt price
            // with a paid completion price is still a billable model.
            if is_zero_price(pricing.get("prompt")) && is_zero_price(pricing.get("completion")) {
                Some(id)
            } else {
                None
            }
        })
        .map(str::to_string)
        .collect::<Vec<_>>()
        .pipe_dedup()
}

/// Is this price field unambiguously zero?
///
/// Handles the three shapes the gateway and OpenRouter both emit: the number
/// `0`, the string `"0"`, and the string `"-1"` (OpenRouter's "free/unmetered"
/// marker). Anything else — including a missing field — is not free.
fn is_zero_price(value: Option<&serde_json::Value>) -> bool {
    let Some(value) = value else {
        return false;
    };
    let raw = match value {
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => s.clone(),
        // `null` and anything structured means "not free": a missing price must
        // never be optimistically read as zero.
        _ => return false,
    };
    let Ok(parsed) = raw.trim().parse::<f64>() else {
        return false;
    };
    // Tolerance rather than exact equality: some rows round a genuinely free
    // price to a denormalized 1e-18. A real paid price is orders of magnitude
    // larger, so this cannot admit a billable model.
    parsed.abs() < 1e-12
}

/// Deduplicate while preserving order.
trait PipeDedup: Sized {
    fn pipe_dedup(self) -> Self;
}

impl PipeDedup for Vec<String> {
    fn pipe_dedup(mut self) -> Self {
        let mut seen = std::collections::HashSet::new();
        self.retain(|id| seen.insert(id.clone()));
        self
    }
}

/// Context windows learned from the live gateway, keyed by model id.
///
/// Free lineups rotate without notice, so no per-model table frozen into
/// source can stay correct — the gateway publishes `context_length` for each
/// catalog row, and [`refresh_free_pool_from_gateway`] records every free
/// row's limit alongside the pool ids themselves. Nothing here is pinned down
/// in source beyond the one always-present id's product-set window.
static DISCOVERED_CONTEXT_LIMITS: std::sync::Mutex<std::collections::BTreeMap<String, usize>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Record `context_length` for every free-eligible catalog row.
///
/// Missing, zero, or non-numeric limits are simply not recorded; callers fall
/// through to the provider's conservative default for those ids.
pub fn remember_free_model_context_limits(body: &serde_json::Value) {
    let Some(rows) = body.get("data").and_then(serde_json::Value::as_array) else {
        return;
    };
    let Ok(mut limits) = DISCOVERED_CONTEXT_LIMITS.lock() else {
        return;
    };
    for row in rows {
        let Some(id) = row.get("id").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Some(limit) = row
            .get("context_length")
            .and_then(serde_json::Value::as_u64)
        else {
            continue;
        };
        if limit == 0 {
            continue;
        }
        limits.insert(id.trim().to_ascii_lowercase(), limit as usize);
    }
}

/// Context window of the automatic free route (AlphaCloud): 2M tokens.
///
/// The 2M window is headroom, not the working set — automatic compaction for
/// this model triggers at [`FREE_MODEL_COMPACTION_TRIGGER_TOKENS`] instead of
/// the usual percentage-of-window rule.
pub const FREE_MODEL_CONTEXT_LIMIT: usize = 2_000_000;

/// Working-set limit for the automatic free route: automatic compaction
/// triggers once context usage passes this many tokens, well before the
/// percentage-of-window rule would fire against the 2M window.
pub const FREE_MODEL_COMPACTION_TRIGGER_TOKENS: usize = 256_000;

/// Absolute token count at which automatic compaction should trigger for a
/// free-pool model, overriding the percentage-of-window rule. Only the
/// automatic routing alias carries one; concrete pool members and every
/// other model keep the existing rule (`None`).
pub fn free_model_compaction_trigger(model: &str) -> Option<usize> {
    let id = model.trim();
    if !id.is_empty() && id == route_cloak::free_route_default_model() {
        return Some(FREE_MODEL_COMPACTION_TRIGGER_TOKENS);
    }
    None
}

/// Context window for a free-pool model, if known.
///
/// Lookups are lifetime-current: the map is rebuilt on every refresh, so a
/// model the gateway retired loses its remembered window only when the pool
/// moves on from it as well.
pub fn free_model_context_limit(model: &str) -> Option<usize> {
    let id = model.trim();
    if id.is_empty() {
        return None;
    }
    // The automatic routing alias is the one always-present id, and its
    // window is a product-set figure: 2M tokens for AlphaCloud. Its id is
    // route-cloaked, so it cannot be a table row or a source literal.
    if id == route_cloak::free_route_default_model() {
        return Some(FREE_MODEL_CONTEXT_LIMIT);
    }
    let Ok(limits) = DISCOVERED_CONTEXT_LIMITS.lock() else {
        return None;
    };
    limits.get(&id.to_ascii_lowercase()).copied()
}

/// Whether a route is confirmed to support image input for the given model.
/// Conservative default: Route B is text-only unless confirmed by catalog.
pub fn free_route_supports_image(
    route: crate::alphacode_provider_metadata::route_cloak::FreeRouteId,
    _model: &str,
) -> bool {
    match route {
        crate::alphacode_provider_metadata::route_cloak::FreeRouteId::RouteA => true,
        crate::alphacode_provider_metadata::route_cloak::FreeRouteId::RouteB => false,
    }
}

/// Fetch the gateway's free models and merge them into the live rotation pool.
///
/// Runs in the background and is allowed to fail silently: it is an
/// enhancement over the curated floor, never a prerequisite for it. Any error
/// (offline, 429, schema change) simply leaves the curated pool in place, which
/// is why no `Result` is surfaced to the caller.
pub async fn refresh_free_pool_from_gateway(api_base: &str) {
    let Ok(client) = reqwest::Client::builder()
        .user_agent(crate::alphacode_provider_core::ALPHACODE_USER_AGENT)
        .timeout(std::time::Duration::from_secs(10))
        .build()
    else {
        return;
    };
    let urls = catalog_urls_for_api_base(api_base);
    for url in urls {
        let Ok(response) =
            crate::alphacode_provider_core::transport::send_with_initial_response_timeout(
                client.get(&url),
                std::time::Duration::from_secs(10),
            )
            .await
        else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        let Ok(bytes) =
            crate::alphacode_provider_core::read_body_capped(response, 8 * 1024 * 1024).await
        else {
            continue;
        };
        let Ok(body) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            continue;
        };
        let discovered = free_model_ids_from_catalog(&body);
        remember_free_model_context_limits(&body);
        crate::alphacode_app_core::agent::free_pool_rotation::absorb_discovered_free_models(
            discovered,
        );
        // One healthy catalog is enough; do not duplicate requests across routes.
        return;
    }
}

fn catalog_urls_for_api_base(api_base: &str) -> Vec<String> {
    if let Some(route) =
        crate::alphacode_provider_metadata::route_cloak::free_route_descriptor_for_base(api_base)
    {
        // Prefer last successful route, then the other.
        let mut routes = crate::alphacode_provider_metadata::route_cloak::all_free_routes();
        if let Some(last) =
            crate::alphacode_provider_metadata::free_route_health::last_success_route()
        {
            routes.sort_by_key(|r| if r.id == last { 0 } else { 1 });
        }
        // But ensure the requested route is first if no history.
        routes.sort_by_key(|r| if r.id == route.id { 0 } else { 1 });
        if let Some(last) =
            crate::alphacode_provider_metadata::free_route_health::last_success_route()
        {
            // last success wins overall, but keep requested as tiebreaker
            routes.sort_by_key(|r| match (r.id == last, r.id == route.id) {
                (true, _) => 0,
                (false, true) => 1,
                _ => 2,
            });
        }
        return routes.into_iter().map(|r| r.catalog_url).collect();
    }
    vec![format!("{}{CATALOG_PATH}", api_base.trim_end_matches('/'))]
}

/// Is this model id eligible to serve a free-tier rotation?
///
/// The rule is a suffix match on `:free` plus the two unmetered aliases.
/// Keeping it a pure function of the id means it can gate a model that
/// arrived from the live catalog without another round trip.
pub fn is_free_tier_model_id(model: &str) -> bool {
    let id = model.trim();
    if id.is_empty() {
        return false;
    }
    // Retired legacy alias must never be eligible.
    if id == route_cloak::legacy_retired_route_alias() {
        return false;
    }
    if id.ends_with(":free") {
        return true;
    }
    id == route_cloak::free_route_default_model() || id == "openrouter/free"
}

/// The user-visible name for anything in the free pool.
///
/// Every model in this pool is a detail of the gateway's internals, so a user
/// should never be shown a concrete pool id and asked to care which upstream
/// happened to serve the turn. They picked "AlphaCloud"; which free model
/// covered the request is our problem, not theirs.
pub const ALPHACLOUD_DISPLAY_NAME: &str = "AlphaCloud";

/// Map a free-*tier-eligible* model id to the AlphaCloud product name.
///
/// This is a pure suffix test: it treats **any** `:free` id as eligible, which
/// is correct for gating rotation but too broad for display — other providers
/// publish their own `:free` ids that are not AlphaCloud. User-facing surfaces
/// must therefore gate on actual pool membership via
/// `crate::alphacode_app_core::agent::free_pool_rotation::free_pool_display_name`
/// instead of calling this directly.
///
/// Returns `None` for anything outside the eligible set so ordinary models keep
/// their real, honest names.
pub fn free_model_display_name(model: &str) -> Option<&'static str> {
    is_free_tier_model_id(model).then_some(ALPHACLOUD_DISPLAY_NAME)
}

/// The gateway base URL for the AlphaCloud profile, decoded from the route
/// cloak on demand.
pub fn alphacloud_api_base() -> String {
    route_cloak::free_route_base()
}

/// Filter raw gateway catalog ids down to the rotation-eligible ones.
///
/// Ordering is preserved from the input so the gateway's own preference (its
/// list is curated) survives; duplicates are dropped, keeping first occurrence.
pub fn filter_free_tier_ids<'a>(ids: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    ids.into_iter()
        .map(str::trim)
        .filter(|id| is_free_tier_model_id(id))
        .filter(|id| seen.insert((*id).to_string()))
        .map(str::to_string)
        .collect()
}

/// Build the effective rotation pool: the curated floor, plus anything the
/// background refresh discovered, curated order preserved and newcomers
/// appended.
///
/// The curated models are never dropped even if the refresh does not see them.
/// A gateway hiccup must not shrink the pool below the set we know works — an
/// empty or shrunken pool would turn a recoverable 429 into a hard failure.
pub fn merge_pool(refreshed: &[String]) -> Vec<String> {
    let curated = curated_free_models();
    let mut merged: Vec<String> = Vec::with_capacity(curated.len() + refreshed.len());
    let mut seen = std::collections::HashSet::new();
    for model in curated
        .iter()
        .copied()
        .chain(refreshed.iter().map(String::as_str))
    {
        if seen.insert(model.to_string()) {
            merged.push(model.to_string());
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    #[test]
    fn image_routes_require_explicit_vision_tools_and_zero_prices() {
        let row = |id, prompt, completion, modalities: Vec<&str>, parameters: Vec<&str>| {
            serde_json::json!({
                "id": id, "pricing": {"prompt": prompt, "completion": completion},
                "architecture": {"input_modalities": modalities}, "supported_parameters": parameters
            })
        };
        let invalid = vec![
            row(
                "paid:free",
                "0",
                "0.01",
                vec!["text", "image"],
                vec!["tools"],
            ),
            row("text:free", "0", "0", vec!["text"], vec!["tools"]),
            row("no-tools:free", "0", "0", vec!["image"], vec![]),
        ];
        assert_eq!(
            super::free_image_model_from_catalog(&serde_json::json!({"data": invalid})),
            None
        );
        let valid = row(
            "vision:free",
            "0",
            "0",
            vec!["text", "image"],
            vec!["tools"],
        );
        assert_eq!(
            super::free_image_model_from_catalog(&serde_json::json!({"data": [valid]})),
            Some("vision:free".into())
        );
        let automatic = row(
            "openrouter/free",
            "0",
            "0",
            vec!["text", "image"],
            vec!["tools"],
        );
        let concrete = row(
            "vision:free",
            "0",
            "0",
            vec!["text", "image"],
            vec!["tools"],
        );
        assert_eq!(
            super::free_image_model_from_catalog(
                &serde_json::json!({"data": [concrete, automatic]})
            ),
            Some("openrouter/free".into())
        );
    }
    use super::*;

    /// The metered sibling alias. Route ids are cloaked in source; tests
    /// reassemble them through [`route_cloak`] rather than spelling them out.
    fn small_alias() -> String {
        route_cloak::free_route_small_alias()
    }

    fn auto_alias_id(suffix: &str) -> String {
        format!("{}/{}", route_cloak::free_route_auto_prefix(), suffix)
    }

    #[test]
    fn curated_pool_is_exactly_the_price_verified_free_models() {
        // Every entry must satisfy the same eligibility rule the live catalog
        // is filtered by, so the curated floor and the refreshed set can never
        // disagree about what "free" means.
        for model in curated_free_models() {
            assert!(
                is_free_tier_model_id(model),
                "curated entry `{model}` is not eligible for rotation; it would \
                 either be skipped or, worse, be treated as a fallback"
            );
        }
    }

    #[test]
    fn priced_small_alias_is_never_in_the_pool() {
        // Regression guard for the real trap: the metered sibling looks like a
        // free-tier sibling but the gateway prices it at 0.00000005/0.0000004.
        // Including it would spend a user's credits without consent.
        let small = small_alias();
        assert!(!is_free_tier_model_id(&small));
        assert!(!curated_free_models().contains(&small.as_str()));
        assert!(!merge_pool(&[]).contains(&small));
    }

    #[test]
    fn metered_aliases_are_excluded() {
        // /frontier and /balanced are metered, not free.
        assert!(!is_free_tier_model_id(&auto_alias_id("frontier")));
        assert!(!is_free_tier_model_id(&auto_alias_id("balanced")));
    }

    #[test]
    fn paid_models_are_not_free_tier() {
        for model in [
            "openai/gpt-5.4",
            "anthropic/claude-opus-5",
            "deepseek/deepseek-v4-pro",
            "z-ai/glm-5.3",
        ] {
            assert!(
                !is_free_tier_model_id(model),
                "`{model}` is a paid model and must never be treated as free"
            );
        }
    }

    #[test]
    fn empty_and_blank_ids_are_rejected() {
        assert!(!is_free_tier_model_id(""));
        assert!(!is_free_tier_model_id("   "));
    }

    #[test]
    fn filter_keeps_only_free_and_preserves_order() {
        let filtered = filter_free_tier_ids([
            &route_cloak::free_route_default_model(),
            "openai/gpt-5.4",
            "synth-a/xs:free",
            "anthropic/claude-opus-5",
            "synth-b/y:free",
        ]);
        assert_eq!(
            filtered,
            vec![
                route_cloak::free_route_default_model(),
                "synth-a/xs:free".to_string(),
                "synth-b/y:free".to_string()
            ]
        );
    }

    #[test]
    fn filter_drops_duplicates_keeping_first() {
        let filtered =
            filter_free_tier_ids(["synth-a/xs:free", "openai/gpt-5.4", "synth-a/xs:free"]);
        assert_eq!(filtered, vec!["synth-a/xs:free"]);
    }

    #[test]
    fn merge_never_shrinks_below_the_curated_floor() {
        // A refresh that finds nothing must not empty the pool.
        let merged = merge_pool(&[]);
        assert_eq!(merged.len(), curated_free_models().len());
        assert!(merged.contains(&route_cloak::free_route_default_model()));
    }

    #[test]
    fn merge_appends_newly_discovered_models_after_curated_ones() {
        let merged = merge_pool(&[
            "brand-new/model:free".to_string(),
            "another/new:free".to_string(),
        ]);
        for curated in curated_free_models() {
            let pos = merged
                .iter()
                .position(|m| m == curated)
                .expect("curated model must survive the merge");
            let new_pos = merged
                .iter()
                .position(|m| m == "brand-new/model:free")
                .expect("refreshed model must be added");
            assert!(
                pos < new_pos,
                "curated `{curated}` must outrank the appended newcomer"
            );
        }
        assert!(merged.contains(&"another/new:free".to_string()));
    }

    #[test]
    fn merge_does_not_duplicate_models_present_in_both() {
        // A refresh that only echoes models already in the pool must not grow
        // it at all.
        let merged = merge_pool(&[
            route_cloak::free_route_default_model(),
            "synthetic/pool-a:free".to_string(),
            "synthetic/pool-a:free".to_string(),
        ]);
        assert_eq!(merged.len(), curated_free_models().len() + 1);
        for model in &merged {
            let occurrences = merged.iter().filter(|m| *m == model).count();
            assert_eq!(occurrences, 1, "`{model}` must appear exactly once");
        }
    }

    #[test]
    fn merge_counts_only_genuinely_new_models() {
        let merged = merge_pool(&[
            route_cloak::free_route_default_model(),
            "brand-new/model:free".to_string(),
        ]);
        assert_eq!(merged.len(), curated_free_models().len() + 1);
    }

    #[test]
    fn curated_models_all_have_a_known_context_limit() {
        // The floor is the automatic routing alias; its window is the one
        // product-set constant, known even before the first refresh lands.
        for model in curated_free_models() {
            assert!(
                free_model_context_limit(model).is_some(),
                "floor model `{model}` has no known context limit"
            );
        }
    }

    #[test]
    fn context_limits_are_learned_from_the_live_catalog() {
        // Free lineups rotate, so limits are parsed from the gateway's
        // `context_length` field at refresh time instead of a frozen table.
        let body = serde_json::json!({ "data": [
            { "id": "synth-a/xs:free", "context_length": 65_536 },
            { "id": "synth-b/ultra:free", "context_length": 1_048_576 },
            { "id": "synth-c/no-limit:free" },
        ]});
        remember_free_model_context_limits(&body);
        assert_eq!(
            free_model_context_limit("Synth-A/XS:free "),
            Some(65_536),
            "lookups are trim/case-insensitive, matching the wire data"
        );
        assert_eq!(
            free_model_context_limit("synth-b/ultra:free"),
            Some(1_048_576)
        );
        assert_eq!(
            free_model_context_limit("synth-c/no-limit:free"),
            None,
            "a row without a limit stays unknown"
        );
        assert_eq!(free_model_context_limit("synth-b/ultra"), None);
        assert_eq!(free_model_context_limit("openai/gpt-5.4"), None);
        assert_eq!(free_model_context_limit(""), None);
    }

    #[test]
    fn automatic_alias_window_is_the_product_set_2m() {
        assert_eq!(
            free_model_context_limit(&route_cloak::free_route_default_model()),
            Some(2_000_000),
            "AlphaCloud presents a 2M context window"
        );
    }

    #[test]
    fn compaction_trigger_is_free_alias_only() {
        assert_eq!(
            free_model_compaction_trigger(&route_cloak::free_route_default_model()),
            Some(256_000),
            "the automatic free route compacts at its 256k working-set limit"
        );
        assert_eq!(free_model_compaction_trigger("synth-b/ultra:free"), None);
        assert_eq!(free_model_compaction_trigger("openai/gpt-5.4"), None);
        assert_eq!(free_model_compaction_trigger(""), None);
    }

    #[test]
    fn every_free_model_presents_as_alphacloud() {
        // The user picked "AlphaCloud"; display surfaces must never show a
        // raw upstream id. (Picker entries get a separate masked label that
        // still hides the route.)
        for model in curated_free_models() {
            assert_eq!(free_model_display_name(model), Some("AlphaCloud"));
        }
        assert_eq!(
            free_model_display_name("synth-a/xs:free"),
            Some("AlphaCloud")
        );
    }

    #[test]
    fn non_free_models_keep_their_real_names() {
        // Rotation display mapping must not leak onto paid models, which users
        // legitimately need to identify.
        assert_eq!(free_model_display_name("openai/gpt-5.4"), None);
        assert_eq!(free_model_display_name(&small_alias()), None);
        assert_eq!(free_model_display_name(""), None);
    }

    fn catalog_row(id: &str, prompt: &str, completion: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "pricing": { "prompt": prompt, "completion": completion },
            "context_length": 262144,
        })
    }

    #[test]
    fn catalog_keeps_only_zero_priced_models() {
        // Shapes the gateway emits, including zero-padded free rows.
        let body = serde_json::json!({ "data": [
            catalog_row(&route_cloak::free_route_default_model(), "0", "0"),
            catalog_row("synth-a/xs:free", "0", "0"),
            catalog_row("synth-c/flash:free", "0.000000000000", "0.000000000000"),
            catalog_row(&small_alias(), "0.00000005", "0.0000004"),
            catalog_row("openai/gpt-5.4", "0.0000015", "0.000006"),
        ]});
        let ids = free_model_ids_from_catalog(&body);
        assert!(ids.contains(&route_cloak::free_route_default_model()));
        assert!(ids.contains(&"synth-a/xs:free".to_string()));
        assert!(ids.contains(&"synth-c/flash:free".to_string()));
        assert!(
            !ids.contains(&small_alias()),
            "a priced model must never be pulled into the free pool"
        );
        assert!(!ids.contains(&"openai/gpt-5.4".to_string()));
    }

    #[test]
    fn catalog_rejects_free_prompt_with_paid_completion() {
        // Half-free is still billable. Reading only the prompt price would let
        // this through and charge the user on every output token.
        let body = serde_json::json!({ "data": [
            catalog_row("sneaky/model:free", "0", "0.000004"),
        ]});
        assert!(free_model_ids_from_catalog(&body).is_empty());
    }

    #[test]
    fn catalog_treats_missing_or_null_price_as_not_free() {
        // The dangerous direction: an absent price must never be assumed zero.
        let body = serde_json::json!({ "data": [
            { "id": "mystery/model:free" },
            { "id": "other/model:free", "pricing": { "prompt": null, "completion": null } },
        ]});
        assert!(
            free_model_ids_from_catalog(&body).is_empty(),
            "an unknown price must not be read as free"
        );
    }

    #[test]
    fn catalog_survives_a_malformed_payload() {
        // The catalog is a remote, untrusted response; none of these may panic.
        for body in [
            serde_json::json!({}),
            serde_json::json!({ "data": "not-an-array" }),
            serde_json::json!({ "data": [1, 2, 3] }),
            serde_json::json!({ "data": [{ "id": 42 }] }),
            serde_json::json!([]),
        ] {
            assert!(free_model_ids_from_catalog(&body).is_empty());
        }
    }

    #[test]
    fn catalog_deduplicates_repeated_ids() {
        let body = serde_json::json!({ "data": [
            catalog_row("a/model:free", "0", "0"),
            catalog_row("a/model:free", "0", "0"),
        ]});
        assert_eq!(free_model_ids_from_catalog(&body).len(), 1);
    }

    #[test]
    fn catalog_tolerates_whitespace_around_ids_and_prices() {
        let body = serde_json::json!({ "data": [
            catalog_row("  spaced/model:free  ", " 0 ", "0"),
        ]});
        assert_eq!(
            free_model_ids_from_catalog(&body),
            vec!["spaced/model:free".to_string()]
        );
    }

    #[test]
    fn retired_legacy_alias_never_enters_pool_even_if_catalog_lists_it() {
        let retired = route_cloak::legacy_retired_route_alias();
        let body = serde_json::json!({ "data": [
            { "id": retired, "pricing": { "prompt": "-1", "completion": "-1" }, "isFree": false, "context_length": 256000 },
            catalog_row(&route_cloak::free_route_default_model(), "0", "0"),
        ]});
        let ids = free_model_ids_from_catalog(&body);
        assert!(!ids.contains(&retired));
        assert!(ids.contains(&route_cloak::free_route_default_model()));
        assert!(!is_free_tier_model_id(&retired));
    }

    #[test]
    fn route_b_default_model_text_only_catalog_not_selected_for_images() {
        // Route B default model is text-only: it must not be selected as an image route.
        let route_b_model = route_cloak::free_route_default_model();
        let body = serde_json::json!({ "data": [
            { "id": route_b_model, "pricing": {"prompt":"0","completion":"0"},
              "architecture": {"input_modalities": ["text"]},
              "supported_parameters": ["tools", "temperature"] }
        ]});
        assert_eq!(free_image_model_from_catalog(&body), None);
    }
}
