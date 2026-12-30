//! Platform breadth: provider catalog, local runtimes, per-agent model
//! routing, accessibility themes, session portability, and doctor depth.
//!
//! These are the surfaces that make AlphaCode feel like a platform rather
//! than a single-model terminal: any provider's models with published
//! capabilities, local runtimes discovered automatically, the right model
//! per agent role, themes for need as well as taste, sessions that export
//! and fork, and a doctor that explains the environment it runs in.

pub mod agent_models;
pub mod catalog;
pub mod doctor_env;
pub mod local_models;
pub mod sessions;
pub mod themes_accessibility;

/// The cached provider catalog, or an empty one when no sync has
/// landed yet. Callers resolving model preferences treat an empty
/// catalog as "capabilities unverified", never as a hard failure.
pub fn cached_catalog() -> catalog::ModelCatalog {
    crate::storage::alphacode_dir()
        .ok()
        .and_then(|home| catalog::load_cached_catalog(&home))
        .unwrap_or_default()
}

/// Per-agent model preferences from the `[models]` config table.
pub fn model_prefs() -> agent_models::AgentModelPrefs {
    agent_models::AgentModelPrefs::from_map(crate::config::config().models.clone())
}
