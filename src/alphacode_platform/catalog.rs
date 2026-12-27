//! Models.dev-style provider/model catalog: parse, cache, query.
//!
//! AlphaCode historically learned model capabilities from hand-maintained
//! family classifiers. Those rot: a new model id falls through to a generic
//! default and the UI/routing then misstates context, vision, and tool
//! support. This module consumes the public catalog shape published at
//! `https://models.dev/api.json` (provider -> models with modalities,
//! limits, and pricing), caches it on disk with ETag/TTL semantics, and
//! exposes a capability matrix the picker and router can query. The
//! classifiers remain the fallback when the catalog has no entry; catalog
//! data wins when present because it is provider-published, not inferred.
//!
//! Network access is explicit ([`sync_catalog`]); every other entry point
//! is pure or reads the cache file, so startup never blocks on the network
//! and tests never touch it.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Canonical catalog endpoint (public, unauthenticated).
pub const CATALOG_URL: &str = "https://models.dev/api.json";
/// Cache file name under the AlphaCode home directory.
pub const CATALOG_CACHE_FILE: &str = "model-catalog.json";
/// How long a cached catalog is considered fresh.
pub const CATALOG_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// Refuse absurd catalogs rather than caching a hostile/corrupt payload.
pub const MAX_CATALOG_BYTES: usize = 32 * 1024 * 1024;
/// Cap retained models per provider; real providers list far fewer.
pub const MAX_MODELS_PER_PROVIDER: usize = 2_000;

/// What a model can do, in the terms routing and UI actually need.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelCapabilities {
    pub vision: bool,
    pub audio_input: bool,
    pub pdf_input: bool,
    /// Output modalities the model can produce (models.dev
    /// `modalities.output`); routing must not send image/audio
    /// generation work to a text-only model.
    #[serde(default)]
    pub text_output: bool,
    #[serde(default)]
    pub image_output: bool,
    #[serde(default)]
    pub audio_output: bool,
    pub tool_calling: bool,
    pub reasoning: bool,
    pub structured_output: bool,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u64>,
    /// USD per million input tokens, when published.
    pub input_cost_per_mtok: Option<f64>,
    /// USD per million output tokens, when published.
    pub output_cost_per_mtok: Option<f64>,
    pub knowledge_cutoff: Option<String>,
    pub release_date: Option<String>,
}

impl ModelCapabilities {
    /// Whether the model satisfies a routing requirement set.
    pub fn satisfies(&self, req: &CapabilityRequirement) -> bool {
        if req.vision && !self.vision {
            return false;
        }
        if req.tool_calling && !self.tool_calling {
            return false;
        }
        if req.reasoning && !self.reasoning {
            return false;
        }
        if let Some(min) = req.min_context_window {
            match self.context_window {
                Some(window) if window >= min => {}
                _ => return false,
            }
        }
        if let Some(max_cost) = req.max_input_cost_per_mtok {
            match self.input_cost_per_mtok {
                Some(cost) if cost <= max_cost => {}
                // Unknown price cannot prove it is under a budget cap.
                _ => return false,
            }
        }
        true
    }

    /// Estimated USD cost of a request shape, when pricing is known.
    pub fn estimate_cost_usd(&self, input_tokens: u64, output_tokens: u64) -> Option<f64> {
        let input = self.input_cost_per_mtok?;
        let output = self.output_cost_per_mtok.unwrap_or(input);
        Some(
            (input_tokens as f64 / 1_000_000.0) * input
                + (output_tokens as f64 / 1_000_000.0) * output,
        )
    }
}

/// Filters a caller (agent role, UI picker, router) can demand.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CapabilityRequirement {
    pub vision: bool,
    pub tool_calling: bool,
    pub reasoning: bool,
    pub min_context_window: Option<u64>,
    pub max_input_cost_per_mtok: Option<f64>,
}

impl CapabilityRequirement {
    pub fn coding() -> Self {
        Self {
            tool_calling: true,
            min_context_window: Some(32_000),
            ..Self::default()
        }
    }
    pub fn vision_coding() -> Self {
        Self {
            vision: true,
            ..Self::coding()
        }
    }
    pub fn cheap_fast() -> Self {
        Self {
            tool_calling: true,
            max_input_cost_per_mtok: Some(1.0),
            ..Self::default()
        }
    }
}

/// One model in the matrix.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogModel {
    pub provider_id: String,
    pub provider_name: String,
    pub model_id: String,
    pub display_name: String,
    pub family: Option<String>,
    pub capabilities: ModelCapabilities,
    /// True when discovered from a local runtime rather than the catalog.
    #[serde(default)]
    pub local: bool,
}

impl CatalogModel {
    /// `provider/model` routing key.
    pub fn route_key(&self) -> String {
        format!("{}/{}", self.provider_id, self.model_id)
    }
    /// Short capability badges for picker rows, e.g. `vision · tools · 200k`.
    pub fn badges(&self) -> Vec<String> {
        let mut badges = Vec::new();
        if self.local {
            badges.push("local".to_string());
        }
        if self.capabilities.vision {
            badges.push("vision".to_string());
        }
        if self.capabilities.tool_calling {
            badges.push("tools".to_string());
        }
        if self.capabilities.reasoning {
            badges.push("reasoning".to_string());
        }
        if let Some(window) = self.capabilities.context_window {
            badges.push(format_context(window));
        }
        badges
    }
}

pub fn format_context(window: u64) -> String {
    if window >= 1_000_000 {
        let millions = window as f64 / 1_000_000.0;
        if (millions.fract()).abs() < f64::EPSILON {
            format!("{}M ctx", millions as u64)
        } else {
            format!("{millions:.1}M ctx")
        }
    } else if window >= 1_000 {
        format!("{}k ctx", window / 1_000)
    } else {
        format!("{window} ctx")
    }
}

/// One provider in the matrix.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CatalogProvider {
    pub id: String,
    pub name: String,
    pub api_base: Option<String>,
    pub env_keys: Vec<String>,
    pub models: BTreeMap<String, CatalogModel>,
}

/// The whole matrix, keyed by provider id.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelCatalog {
    pub providers: BTreeMap<String, CatalogProvider>,
    /// Unix seconds when this copy was fetched/built.
    pub fetched_at_unix: u64,
    pub etag: Option<String>,
}

impl ModelCatalog {
    pub fn model_count(&self) -> usize {
        self.providers.values().map(|p| p.models.len()).sum()
    }
    pub fn provider_count(&self) -> usize {
        self.providers.len()
    }
    pub fn is_empty(&self) -> bool {
        self.model_count() == 0
    }
    pub fn age(&self, now: SystemTime) -> Option<Duration> {
        let now = now.duration_since(UNIX_EPOCH).ok()?.as_secs();
        Some(Duration::from_secs(
            now.saturating_sub(self.fetched_at_unix),
        ))
    }
    pub fn is_fresh(&self, now: SystemTime) -> bool {
        self.age(now).is_some_and(|age| age <= CATALOG_TTL)
    }

    /// Look up by `provider/model`, bare model id (unique match wins), or
    /// `provider:model`. Ambiguous bare ids return `None` rather than
    /// guessing a provider the user did not name.
    pub fn lookup(&self, query: &str) -> Option<&CatalogModel> {
        let query = query.trim();
        if query.is_empty() {
            return None;
        }
        for separator in ['/', ':'] {
            if let Some((provider, model)) = query.split_once(separator)
                && let Some(found) = self
                    .providers
                    .get(&normalize_id(provider))
                    .and_then(|p| p.models.get(model))
            {
                return Some(found);
            }
        }
        let mut found: Option<&CatalogModel> = None;
        for provider in self.providers.values() {
            if let Some(model) = provider.models.get(query) {
                if found.is_some() {
                    return None; // ambiguous bare id
                }
                found = Some(model);
            }
        }
        found
    }

    /// All models satisfying a requirement, cheapest-then-largest-context
    /// first so a picker/router default is deterministic.
    pub fn matching(&self, req: &CapabilityRequirement) -> Vec<&CatalogModel> {
        let mut models: Vec<&CatalogModel> = self
            .providers
            .values()
            .flat_map(|p| p.models.values())
            .filter(|m| m.capabilities.satisfies(req))
            .collect();
        models.sort_by(|a, b| {
            let cost =
                |m: &CatalogModel| m.capabilities.input_cost_per_mtok.unwrap_or(f64::INFINITY);
            cost(a)
                .partial_cmp(&cost(b))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    b.capabilities
                        .context_window
                        .unwrap_or(0)
                        .cmp(&a.capabilities.context_window.unwrap_or(0))
                })
                .then_with(|| a.route_key().cmp(&b.route_key()))
        });
        models
    }

    /// Free-text search over provider/model/display names for pickers.
    pub fn search(&self, needle: &str, limit: usize) -> Vec<&CatalogModel> {
        let needle = needle.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let mut scored: Vec<(u8, &CatalogModel)> = Vec::new();
        for provider in self.providers.values() {
            for model in provider.models.values() {
                let rank = if model.model_id.to_ascii_lowercase() == needle {
                    0
                } else if model.model_id.to_ascii_lowercase().starts_with(&needle) {
                    1
                } else if model.display_name.to_ascii_lowercase().contains(&needle)
                    || model.model_id.to_ascii_lowercase().contains(&needle)
                {
                    2
                } else if provider.name.to_ascii_lowercase().contains(&needle)
                    || provider.id.contains(&needle)
                {
                    3
                } else {
                    continue;
                };
                scored.push((rank, model));
            }
        }
        scored.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.route_key().cmp(&b.1.route_key()))
        });
        scored.into_iter().take(limit).map(|(_, m)| m).collect()
    }

    /// Merge locally discovered models in; local entries win on key clash
    /// because they describe what is actually running on this machine.
    pub fn merge_local(&mut self, models: Vec<CatalogModel>) {
        for model in models {
            let provider = self
                .providers
                .entry(model.provider_id.clone())
                .or_insert_with(|| CatalogProvider {
                    id: model.provider_id.clone(),
                    name: model.provider_name.clone(),
                    ..CatalogProvider::default()
                });
            provider.models.insert(model.model_id.clone(), model);
        }
    }

    /// Providers whose credentials appear present (any listed env key set).
    /// Presence only — values are never read into the catalog or logged.
    pub fn configured_provider_ids(&self, env_present: impl Fn(&str) -> bool) -> Vec<String> {
        self.providers
            .values()
            .filter(|p| p.env_keys.iter().any(|key| env_present(key)))
            .map(|p| p.id.clone())
            .collect()
    }
}

fn normalize_id(id: &str) -> String {
    id.trim().to_ascii_lowercase().replace(['_', ' '], "-")
}

// ── Parsing the published shape ─────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct RawProvider {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    api: Option<String>,
    #[serde(default)]
    env: Vec<String>,
    #[serde(default)]
    models: BTreeMap<String, RawModel>,
}

#[derive(Debug, Deserialize)]
struct RawModel {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    family: Option<String>,
    #[serde(default)]
    attachment: bool,
    #[serde(default)]
    reasoning: bool,
    #[serde(default)]
    tool_call: bool,
    #[serde(default)]
    structured_output: bool,
    #[serde(default)]
    knowledge: Option<String>,
    #[serde(default)]
    release_date: Option<String>,
    #[serde(default)]
    modalities: RawModalities,
    #[serde(default)]
    limit: RawLimit,
    #[serde(default)]
    cost: RawCost,
}

#[derive(Debug, Default, Deserialize)]
struct RawModalities {
    #[serde(default)]
    input: Vec<String>,
    #[serde(default)]
    output: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawLimit {
    #[serde(default)]
    context: Option<u64>,
    #[serde(default)]
    output: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
struct RawCost {
    #[serde(default)]
    input: Option<f64>,
    #[serde(default)]
    output: Option<f64>,
}

/// Parse a models.dev-shaped payload. Tolerant of missing optional fields,
/// strict about the top-level shape: a payload that is not an object of
/// providers is refused instead of cached as an empty catalog.
pub fn parse_catalog_json(
    bytes: &[u8],
    fetched_at_unix: u64,
    etag: Option<String>,
) -> Result<ModelCatalog, String> {
    if bytes.len() > MAX_CATALOG_BYTES {
        return Err(format!(
            "catalog payload {} bytes exceeds {} byte cap",
            bytes.len(),
            MAX_CATALOG_BYTES
        ));
    }
    let raw: BTreeMap<String, RawProvider> =
        serde_json::from_slice(bytes).map_err(|e| format!("catalog parse failed: {e}"))?;
    if raw.is_empty() {
        return Err("catalog payload contained no providers".to_string());
    }
    let mut catalog = ModelCatalog {
        fetched_at_unix,
        etag,
        ..ModelCatalog::default()
    };
    for (key, raw_provider) in raw {
        let provider_id = normalize_id(raw_provider.id.as_deref().unwrap_or(&key));
        if provider_id.is_empty() {
            continue;
        }
        let provider_name = raw_provider
            .name
            .clone()
            .unwrap_or_else(|| provider_id.clone());
        let mut provider = CatalogProvider {
            id: provider_id.clone(),
            name: provider_name.clone(),
            api_base: raw_provider.api.clone(),
            env_keys: raw_provider.env.clone(),
            models: BTreeMap::new(),
        };
        for (model_key, raw_model) in raw_provider.models {
            if provider.models.len() >= MAX_MODELS_PER_PROVIDER {
                break;
            }
            let model_id = raw_model.id.clone().unwrap_or(model_key);
            if model_id.trim().is_empty() {
                continue;
            }
            let input = &raw_model.modalities.input;
            let has = |kind: &str| input.iter().any(|m| m.eq_ignore_ascii_case(kind));
            let output = &raw_model.modalities.output;
            let emits = |kind: &str| output.iter().any(|m| m.eq_ignore_ascii_case(kind));
            let capabilities = ModelCapabilities {
                vision: has("image") || raw_model.attachment && has("image"),
                audio_input: has("audio"),
                pdf_input: has("pdf"),
                // Absent output list means a conventional text model.
                text_output: output.is_empty() || emits("text"),
                image_output: emits("image"),
                audio_output: emits("audio"),
                tool_calling: raw_model.tool_call,
                reasoning: raw_model.reasoning,
                structured_output: raw_model.structured_output,
                context_window: raw_model.limit.context.filter(|v| *v > 0),
                max_output_tokens: raw_model.limit.output.filter(|v| *v > 0),
                input_cost_per_mtok: raw_model.cost.input.filter(|v| *v >= 0.0),
                output_cost_per_mtok: raw_model.cost.output.filter(|v| *v >= 0.0),
                knowledge_cutoff: raw_model.knowledge.clone(),
                release_date: raw_model.release_date.clone(),
            };
            provider.models.insert(
                model_id.clone(),
                CatalogModel {
                    provider_id: provider_id.clone(),
                    provider_name: provider_name.clone(),
                    display_name: raw_model.name.clone().unwrap_or_else(|| model_id.clone()),
                    model_id,
                    family: raw_model.family.clone(),
                    capabilities,
                    local: false,
                },
            );
        }
        if !provider.models.is_empty() {
            catalog.providers.insert(provider_id, provider);
        }
    }
    if catalog.is_empty() {
        return Err("catalog payload contained no models".to_string());
    }
    Ok(catalog)
}

// ── Cache ───────────────────────────────────────────────────────────────────

pub fn catalog_cache_path(home: &Path) -> PathBuf {
    home.join(CATALOG_CACHE_FILE)
}

/// Load the cached catalog, if present and parseable. A corrupt cache is
/// treated as absent (next sync rewrites it), never as a startup error.
pub fn load_cached_catalog(home: &Path) -> Option<ModelCatalog> {
    let bytes = std::fs::read(catalog_cache_path(home)).ok()?;
    if bytes.len() > MAX_CATALOG_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

/// Persist atomically (write-temp-then-rename) so a crash mid-sync cannot
/// leave a torn catalog for the next launch.
pub fn store_cached_catalog(home: &Path, catalog: &ModelCatalog) -> std::io::Result<()> {
    std::fs::create_dir_all(home)?;
    let path = catalog_cache_path(home);
    // Unique staging name + retrying rename: two syncs racing (or a
    // reader holding the cache open on Windows) must not collide on
    // one staging file or fail the publish.
    let tmp = path.with_extension(format!(
        "json.tmp-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    let bytes = serde_json::to_vec(catalog).map_err(std::io::Error::other)?;
    std::fs::write(&tmp, bytes)?;
    crate::alphacode_storage::rename_replacing(&tmp, &path)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncOutcome {
    /// Server said the cached copy is current (304).
    NotModified,
    /// Fresh catalog downloaded and cached.
    Updated { providers: usize, models: usize },
    /// Network failed; the stale cache (if any) remains authoritative.
    FailedKeepingCache { error: String },
}

/// Download (conditionally, when an ETag is cached) and cache the catalog.
/// Blocking with a bounded timeout; callers run it off the UI thread.
pub fn sync_catalog(home: &Path, url: &str) -> SyncOutcome {
    let cached = load_cached_catalog(home);
    let client = match reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(concat!("alphacode/", env!("CARGO_PKG_VERSION")))
        .build()
    {
        Ok(client) => client,
        Err(error) => {
            return SyncOutcome::FailedKeepingCache {
                error: error.to_string(),
            };
        }
    };
    let mut request = client.get(url);
    if let Some(etag) = cached.as_ref().and_then(|c| c.etag.as_deref()) {
        request = request.header(reqwest::header::IF_NONE_MATCH, etag);
    }
    let response = match request.send() {
        Ok(response) => response,
        Err(error) => {
            return SyncOutcome::FailedKeepingCache {
                error: error.to_string(),
            };
        }
    };
    if response.status() == reqwest::StatusCode::NOT_MODIFIED {
        if let Some(mut catalog) = cached {
            catalog.fetched_at_unix = now_unix();
            let _ = store_cached_catalog(home, &catalog);
        }
        return SyncOutcome::NotModified;
    }
    if !response.status().is_success() {
        return SyncOutcome::FailedKeepingCache {
            error: format!("catalog endpoint returned {}", response.status()),
        };
    }
    let etag = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let bytes = match response.bytes() {
        Ok(bytes) => bytes,
        Err(error) => {
            return SyncOutcome::FailedKeepingCache {
                error: error.to_string(),
            };
        }
    };
    match parse_catalog_json(&bytes, now_unix(), etag) {
        Ok(catalog) => {
            let outcome = SyncOutcome::Updated {
                providers: catalog.provider_count(),
                models: catalog.model_count(),
            };
            match store_cached_catalog(home, &catalog) {
                Ok(()) => outcome,
                Err(error) => SyncOutcome::FailedKeepingCache {
                    error: format!("catalog downloaded but cache write failed: {error}"),
                },
            }
        }
        Err(error) => SyncOutcome::FailedKeepingCache { error },
    }
}

/// Sync only when the cached catalog is missing or past its TTL.
/// Returns `None` when the cache is fresh (no network touched) —
/// the startup path schedules this on a background thread so a slow
/// or failing endpoint never blocks launch, and failure keeps the
/// stale cache authoritative.
pub fn sync_catalog_if_stale(home: &Path, url: &str) -> Option<SyncOutcome> {
    if let Some(cached) = load_cached_catalog(home)
        && cached.is_fresh(SystemTime::now())
    {
        return None;
    }
    Some(sync_catalog(home, url))
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
      "acme": {"id":"acme","name":"Acme AI","api":"https://api.acme.example/v1",
        "env":["ACME_API_KEY"],
        "models":{
          "acme-large":{"id":"acme-large","name":"Acme Large","family":"acme",
            "attachment":true,"reasoning":true,"tool_call":true,"structured_output":true,
            "modalities":{"input":["text","image","pdf"],"output":["text"]},
            "limit":{"context":200000,"output":32000},"cost":{"input":3.0,"output":15.0}},
          "acme-small":{"id":"acme-small","name":"Acme Small","tool_call":true,
            "modalities":{"input":["text"],"output":["text"]},
            "limit":{"context":128000,"output":8000},"cost":{"input":0.2,"output":0.8}}
        }},
      "globex": {"id":"globex","name":"Globex","env":["GLOBEX_KEY"],
        "models":{"acme-large":{"id":"acme-large","name":"Globex Large","tool_call":false,
          "limit":{"context":64000}}}}
    }"#;

    fn sample() -> ModelCatalog {
        parse_catalog_json(SAMPLE.as_bytes(), 1_700_000_000, Some("v1".into())).unwrap()
    }

    #[test]
    fn parses_capability_matrix() {
        let catalog = sample();
        assert_eq!(catalog.provider_count(), 2);
        assert_eq!(catalog.model_count(), 3);
        let large = catalog.lookup("acme/acme-large").unwrap();
        assert!(large.capabilities.vision);
        assert!(large.capabilities.text_output);
        assert!(!large.capabilities.image_output);
        assert!(large.capabilities.pdf_input);
        assert!(large.capabilities.tool_calling);
        assert_eq!(large.capabilities.context_window, Some(200_000));
        assert!(large.badges().contains(&"vision".to_string()));
        assert!(large.badges().contains(&"200k ctx".to_string()));
    }

    #[test]
    fn ambiguous_bare_id_refuses_to_guess() {
        let catalog = sample();
        assert!(catalog.lookup("acme-large").is_none());
        assert!(catalog.lookup("acme-small").is_some());
        assert!(catalog.lookup("globex:acme-large").is_some());
        assert!(catalog.lookup("nope").is_none());
    }

    #[test]
    fn requirement_filtering_and_cost() {
        let catalog = sample();
        let vision = catalog.matching(&CapabilityRequirement::vision_coding());
        assert_eq!(vision.len(), 1);
        let cheap = catalog.matching(&CapabilityRequirement::cheap_fast());
        assert_eq!(cheap[0].model_id, "acme-small");
        let large = catalog.lookup("acme/acme-large").unwrap();
        assert_eq!(
            large.capabilities.estimate_cost_usd(1_000_000, 100_000),
            Some(4.5)
        );
    }

    #[test]
    fn rejects_garbage_payloads() {
        assert!(parse_catalog_json(b"[]", 0, None).is_err());
        assert!(parse_catalog_json(b"{}", 0, None).is_err());
        assert!(parse_catalog_json(b"not json", 0, None).is_err());
    }

    #[test]
    fn cache_round_trip_and_freshness() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = sample();
        store_cached_catalog(dir.path(), &catalog).unwrap();
        let loaded = load_cached_catalog(dir.path()).unwrap();
        assert_eq!(loaded, catalog);
        let fetched = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert!(loaded.is_fresh(fetched + Duration::from_secs(3600)));
        assert!(!loaded.is_fresh(fetched + CATALOG_TTL + Duration::from_secs(1)));
    }

    #[test]
    fn sync_if_stale_skips_network_when_cache_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let mut catalog = sample();
        catalog.fetched_at_unix = now_unix();
        store_cached_catalog(dir.path(), &catalog).unwrap();
        // Unreachable URL proves no fetch is attempted while fresh.
        assert_eq!(
            sync_catalog_if_stale(dir.path(), "http://127.0.0.1:9/catalog"),
            None
        );
        // Stale cache: sync is attempted and failure keeps the cache.
        catalog.fetched_at_unix = 0;
        store_cached_catalog(dir.path(), &catalog).unwrap();
        assert!(matches!(
            sync_catalog_if_stale(dir.path(), "http://127.0.0.1:9/catalog"),
            Some(SyncOutcome::FailedKeepingCache { .. })
        ));
        assert!(load_cached_catalog(dir.path()).is_some());
    }

    #[test]
    fn search_ranks_exact_first() {
        let catalog = sample();
        let hits = catalog.search("acme-small", 10);
        assert_eq!(hits[0].model_id, "acme-small");
        assert!(catalog.search("  ", 10).is_empty());
    }

    #[test]
    fn configured_providers_use_presence_only() {
        let catalog = sample();
        let configured = catalog.configured_provider_ids(|key| key == "ACME_API_KEY");
        assert_eq!(configured, vec!["acme".to_string()]);
    }

    #[test]
    fn format_context_labels() {
        assert_eq!(format_context(200_000), "200k ctx");
        assert_eq!(format_context(1_000_000), "1M ctx");
        assert_eq!(format_context(1_500_000), "1.5M ctx");
        assert_eq!(format_context(512), "512 ctx");
    }
}
