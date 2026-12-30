//! Per-agent / per-role model selection.
//!
//! One global model is the wrong default: exploration wants cheap+fast,
//! planning wants reasoning, compaction wants long context at low cost,
//! and the main build loop wants the strongest tool caller available.
//! This module resolves a model for a named role from user preferences
//! (config map), validates it against the catalog capability matrix, and
//! falls back deterministically — with the reason recorded, so the UI can
//! say *why* a role is not running the model the user picked instead of
//! silently substituting.

use super::catalog::{CapabilityRequirement, CatalogModel, ModelCatalog};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Roles AlphaCode routes separately. Custom agent names resolve through
/// the same preference map by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRole {
    Build,
    Plan,
    Explore,
    SwarmWorker,
    Compaction,
    Title,
    Review,
}

impl AgentRole {
    pub fn key(self) -> &'static str {
        match self {
            Self::Build => "build",
            Self::Plan => "plan",
            Self::Explore => "explore",
            Self::SwarmWorker => "swarm",
            Self::Compaction => "compaction",
            Self::Title => "title",
            Self::Review => "review",
        }
    }
    pub fn all() -> [Self; 7] {
        [
            Self::Build,
            Self::Plan,
            Self::Explore,
            Self::SwarmWorker,
            Self::Compaction,
            Self::Title,
            Self::Review,
        ]
    }
    /// Capability floor a role needs to function at all.
    pub fn requirement(self) -> CapabilityRequirement {
        match self {
            Self::Build | Self::SwarmWorker | Self::Review => CapabilityRequirement::coding(),
            Self::Plan => CapabilityRequirement {
                reasoning: true,
                min_context_window: Some(64_000),
                ..CapabilityRequirement::default()
            },
            Self::Explore | Self::Title => CapabilityRequirement::cheap_fast(),
            Self::Compaction => CapabilityRequirement {
                min_context_window: Some(128_000),
                ..CapabilityRequirement::default()
            },
        }
    }
    /// Roles where a cheap model is a feature, not a compromise; used to
    /// pick catalog defaults when the user configured nothing.
    pub fn prefers_cheap(self) -> bool {
        matches!(self, Self::Explore | Self::Title | Self::Compaction)
    }
}

/// User preferences: role/agent name -> `provider/model` (or bare model).
/// Serializes as the `[models]` config table.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentModelPrefs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default, flatten)]
    pub by_role: BTreeMap<String, String>,
}

impl AgentModelPrefs {
    pub fn set(&mut self, role_key: &str, model: &str) {
        if role_key == "default" {
            self.default = Some(model.to_string());
        } else {
            self.by_role
                .insert(normalize_role_key(role_key), model.to_string());
        }
    }
    pub fn get(&self, role_key: &str) -> Option<&str> {
        if role_key == "default" {
            return self.default.as_deref();
        }
        self.by_role
            .get(&normalize_role_key(role_key))
            .map(String::as_str)
            .or(self.default.as_deref())
    }
    /// Parse the `[models]` TOML table body (`build = "acme/large"` lines
    /// are handled by the config loader; this accepts the decoded map).
    pub fn from_map(map: BTreeMap<String, String>) -> Self {
        let mut prefs = Self::default();
        for (key, value) in map {
            let value = value.trim().to_string();
            if !value.is_empty() {
                prefs.set(&key, &value);
            }
        }
        prefs
    }
    pub fn validate_keys(&self) -> Vec<String> {
        let known: Vec<&str> = AgentRole::all().iter().map(|r| r.key()).collect();
        self.by_role
            .keys()
            .filter(|key| !known.contains(&key.as_str()))
            .map(|key| {
                format!(
                    "models.{key}: not a built-in role ({}); treated as a custom agent name",
                    known.join(", ")
                )
            })
            .collect()
    }
}

fn normalize_role_key(key: &str) -> String {
    key.trim().to_ascii_lowercase().replace(['-', ' '], "_")
}

#[derive(Debug, Clone, PartialEq)]
pub enum ResolutionSource {
    /// Explicit per-call override (CLI flag / picker).
    Explicit,
    /// User preference for this role/agent.
    Preference,
    /// User default preference.
    DefaultPreference,
    /// Catalog pick satisfying the role requirement.
    CatalogPick,
    /// Nothing resolved; caller keeps its existing model.
    Unresolved,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedModel {
    pub route_key: String,
    pub source: ResolutionSource,
    /// Human-readable explanation, including why a preference was skipped.
    pub explanation: String,
    pub capabilities_known: bool,
}

/// Resolve the model for a role/agent.
///
/// Precedence: explicit override > role preference > default preference >
/// catalog pick. A preference that exists in the catalog but fails the
/// role's capability floor is *skipped with a recorded reason* (a title
/// model without tool calling must not become the build model by typo).
/// A preference absent from the catalog is honored as-is — the catalog
/// may lag a brand-new model — but flagged `capabilities_known: false`.
pub fn resolve_model(
    catalog: &ModelCatalog,
    prefs: &AgentModelPrefs,
    role: AgentRole,
    explicit: Option<&str>,
) -> ResolvedModel {
    resolve_named(
        catalog,
        prefs,
        role.key(),
        role.requirement(),
        role.prefers_cheap(),
        explicit,
    )
}

/// Same resolution for a custom agent name with caller-supplied floor.
pub fn resolve_named(
    catalog: &ModelCatalog,
    prefs: &AgentModelPrefs,
    name: &str,
    requirement: CapabilityRequirement,
    prefers_cheap: bool,
    explicit: Option<&str>,
) -> ResolvedModel {
    let mut skipped: Vec<String> = Vec::new();
    let candidates: Vec<(Option<&str>, ResolutionSource)> = vec![
        (explicit, ResolutionSource::Explicit),
        (
            prefs
                .by_role
                .get(&normalize_role_key(name))
                .map(String::as_str),
            ResolutionSource::Preference,
        ),
        (
            prefs.default.as_deref(),
            ResolutionSource::DefaultPreference,
        ),
    ];
    for (candidate, source) in candidates {
        let Some(candidate) = candidate.map(str::trim).filter(|c| !c.is_empty()) else {
            continue;
        };
        match catalog.lookup(candidate) {
            Some(model) if model.capabilities.satisfies(&requirement) => {
                return ResolvedModel {
                    route_key: model.route_key(),
                    source,
                    explanation: explain(&skipped, &format!("using {}", model.route_key())),
                    capabilities_known: true,
                };
            }
            Some(model) => {
                skipped.push(format!(
                    "{} does not meet the {name} capability floor ({})",
                    model.route_key(),
                    requirement_gap(model, &requirement)
                ));
            }
            None => {
                return ResolvedModel {
                    route_key: candidate.to_string(),
                    source,
                    explanation: explain(
                        &skipped,
                        &format!("using {candidate} (not in catalog; capabilities unverified)"),
                    ),
                    capabilities_known: false,
                };
            }
        }
    }
    // Catalog pick: matching() is cheapest-first; strong roles want the
    // largest context among tool callers instead, so re-rank for them.
    let matching = catalog.matching(&requirement);
    let pick = if prefers_cheap {
        matching.first().copied()
    } else {
        matching
            .iter()
            .max_by_key(|m| m.capabilities.context_window.unwrap_or(0))
            .copied()
    };
    match pick {
        Some(model) => ResolvedModel {
            route_key: model.route_key(),
            source: ResolutionSource::CatalogPick,
            explanation: explain(
                &skipped,
                &format!("catalog pick {} for {name}", model.route_key()),
            ),
            capabilities_known: true,
        },
        None => ResolvedModel {
            route_key: String::new(),
            source: ResolutionSource::Unresolved,
            explanation: explain(&skipped, &format!("no model satisfies the {name} floor")),
            capabilities_known: false,
        },
    }
}

fn explain(skipped: &[String], tail: &str) -> String {
    if skipped.is_empty() {
        tail.to_string()
    } else {
        format!("{}; {tail}", skipped.join("; "))
    }
}

fn requirement_gap(model: &CatalogModel, req: &CapabilityRequirement) -> String {
    let caps = &model.capabilities;
    let mut gaps = Vec::new();
    if req.vision && !caps.vision {
        gaps.push("no vision".to_string());
    }
    if req.tool_calling && !caps.tool_calling {
        gaps.push("no tool calling".to_string());
    }
    if req.reasoning && !caps.reasoning {
        gaps.push("no reasoning".to_string());
    }
    if let Some(min) = req.min_context_window
        && caps.context_window.is_none_or(|w| w < min)
    {
        gaps.push(format!("context below {min}"));
    }
    if gaps.is_empty() {
        "capability mismatch".to_string()
    } else {
        gaps.join(", ")
    }
}

/// The model a spawn should use from preferences alone, or `None`
/// when neither an explicit override nor a preference names one.
/// Unlike [`resolve_model`] this never falls through to a catalog
/// pick: at spawn time the alternative is inheriting the
/// coordinator's model, which beats an arbitrary catalog choice.
pub fn preferred_model(
    catalog: &ModelCatalog,
    prefs: &AgentModelPrefs,
    role: AgentRole,
    explicit: Option<&str>,
) -> Option<ResolvedModel> {
    let resolved = resolve_model(catalog, prefs, role, explicit);
    matches!(
        resolved.source,
        ResolutionSource::Explicit
            | ResolutionSource::Preference
            | ResolutionSource::DefaultPreference
    )
    .then_some(resolved)
}

/// [`preferred_model`] for a custom agent name.
pub fn preferred_named_model(
    catalog: &ModelCatalog,
    prefs: &AgentModelPrefs,
    name: &str,
    explicit: Option<&str>,
) -> Option<ResolvedModel> {
    let resolved = resolve_named(
        catalog,
        prefs,
        name,
        CapabilityRequirement::coding(),
        false,
        explicit,
    );
    matches!(
        resolved.source,
        ResolutionSource::Explicit
            | ResolutionSource::Preference
            | ResolutionSource::DefaultPreference
    )
    .then_some(resolved)
}

/// Resolve every built-in role at once (settings screen / doctor output).
pub fn resolve_all_roles(
    catalog: &ModelCatalog,
    prefs: &AgentModelPrefs,
) -> Vec<(AgentRole, ResolvedModel)> {
    AgentRole::all()
        .into_iter()
        .map(|role| (role, resolve_model(catalog, prefs, role, None)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::catalog::parse_catalog_json;
    use super::*;

    fn catalog() -> ModelCatalog {
        parse_catalog_json(
            br#"{"acme":{"id":"acme","name":"Acme","models":{
              "large":{"id":"large","tool_call":true,"reasoning":true,"limit":{"context":200000},"cost":{"input":3.0}},
              "small":{"id":"small","tool_call":true,"limit":{"context":128000},"cost":{"input":0.2}},
              "chatty":{"id":"chatty","tool_call":false,"limit":{"context":128000},"cost":{"input":0.1}}
            }}}"#,
            0,
            None,
        )
        .unwrap()
    }

    #[test]
    fn preference_wins_when_capable() {
        let mut prefs = AgentModelPrefs::default();
        prefs.set("build", "acme/small");
        prefs.set("default", "acme/large");
        let resolved = resolve_model(&catalog(), &prefs, AgentRole::Build, None);
        assert_eq!(resolved.route_key, "acme/small");
        assert_eq!(resolved.source, ResolutionSource::Preference);
    }

    #[test]
    fn incapable_preference_is_skipped_with_reason() {
        let mut prefs = AgentModelPrefs::default();
        prefs.set("build", "acme/chatty");
        prefs.set("default", "acme/large");
        let resolved = resolve_model(&catalog(), &prefs, AgentRole::Build, None);
        assert_eq!(resolved.route_key, "acme/large");
        assert!(
            resolved.explanation.contains("no tool calling"),
            "{}",
            resolved.explanation
        );
    }

    #[test]
    fn unknown_model_is_honored_but_flagged() {
        let mut prefs = AgentModelPrefs::default();
        prefs.set("build", "acme/brand-new");
        let resolved = resolve_model(&catalog(), &prefs, AgentRole::Build, None);
        assert_eq!(resolved.route_key, "acme/brand-new");
        assert!(!resolved.capabilities_known);
    }

    #[test]
    fn catalog_pick_differs_by_role_economics() {
        let prefs = AgentModelPrefs::default();
        let explore = resolve_model(&catalog(), &prefs, AgentRole::Explore, None);
        assert_eq!(explore.route_key, "acme/small");
        let build = resolve_model(&catalog(), &prefs, AgentRole::Build, None);
        assert_eq!(build.route_key, "acme/large");
        let plan = resolve_model(&catalog(), &prefs, AgentRole::Plan, None);
        assert_eq!(plan.route_key, "acme/large");
    }

    #[test]
    fn explicit_override_beats_preferences() {
        let mut prefs = AgentModelPrefs::default();
        prefs.set("build", "acme/small");
        let resolved = resolve_model(&catalog(), &prefs, AgentRole::Build, Some("acme/large"));
        assert_eq!(resolved.source, ResolutionSource::Explicit);
    }

    #[test]
    fn preferred_model_never_catalog_picks_over_inheritance() {
        // No preference: spawn inherits the coordinator, even though
        // the catalog could pick a model.
        assert!(
            preferred_model(
                &catalog(),
                &AgentModelPrefs::default(),
                AgentRole::SwarmWorker,
                None
            )
            .is_none()
        );
        let mut prefs = AgentModelPrefs::default();
        prefs.set("swarm", "acme/small");
        let resolved = preferred_model(&catalog(), &prefs, AgentRole::SwarmWorker, None).unwrap();
        assert_eq!(resolved.route_key, "acme/small");
        // Empty catalog (no sync yet): preference honored unverified.
        let resolved = preferred_model(
            &ModelCatalog::default(),
            &prefs,
            AgentRole::SwarmWorker,
            None,
        )
        .unwrap();
        assert_eq!(resolved.route_key, "acme/small");
        assert!(!resolved.capabilities_known);
    }

    #[test]
    fn prefs_round_trip_and_key_validation() {
        let prefs = AgentModelPrefs::from_map(BTreeMap::from([
            ("default".to_string(), "acme/large".to_string()),
            ("my-agent".to_string(), "acme/small".to_string()),
        ]));
        assert_eq!(prefs.get("my_agent"), Some("acme/small"));
        assert_eq!(prefs.get("build"), Some("acme/large"));
        assert_eq!(prefs.validate_keys().len(), 1);
        let json = serde_json::to_string(&prefs).unwrap();
        let back: AgentModelPrefs = serde_json::from_str(&json).unwrap();
        assert_eq!(back, prefs);
    }
}
