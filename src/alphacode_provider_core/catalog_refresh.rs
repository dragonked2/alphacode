use crate::alphacode_provider_core::ModelRoute;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

type CatalogRouteKey<'a> = (&'a str, &'a str, &'a str);
type CatalogRouteSnapshot<'a> = (bool, Cow<'a, str>, Option<u64>);
type CatalogRouteMap<'a> = HashMap<CatalogRouteKey<'a>, CatalogRouteSnapshot<'a>>;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelCatalogRefreshSummary {
    pub model_count_before: usize,
    pub model_count_after: usize,
    pub models_added: usize,
    pub models_removed: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models_added_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models_removed_names: Vec<String>,
    pub route_count_before: usize,
    pub route_count_after: usize,
    pub routes_added: usize,
    pub routes_removed: usize,
    pub routes_changed: usize,
}

pub fn summarize_model_catalog_refresh(
    before_models: Vec<String>,
    after_models: Vec<String>,
    before_routes: Vec<ModelRoute>,
    after_routes: Vec<ModelRoute>,
) -> ModelCatalogRefreshSummary {
    fn is_display_only_age_suffix(detail: &str) -> bool {
        let detail = detail.trim();
        ["m ago", "h ago", "d ago"]
            .iter()
            .find_map(|suffix| detail.strip_suffix(suffix))
            .is_some_and(|prefix| !prefix.is_empty() && prefix.chars().all(|c| c.is_ascii_digit()))
    }

    fn normalize_route_refresh_detail(detail: &str) -> Cow<'_, str> {
        let detail = detail.trim();
        if detail.is_empty() {
            return Cow::Borrowed("");
        }
        if is_display_only_age_suffix(detail) {
            return Cow::Borrowed("");
        }
        if let Some((prefix, suffix)) = detail.rsplit_once(',')
            && is_display_only_age_suffix(suffix)
        {
            return Cow::Owned(prefix.trim_end().trim_end_matches(',').trim().to_string());
        }
        Cow::Borrowed(detail)
    }

    let before_model_set: HashSet<&str> = before_models.iter().map(String::as_str).collect();
    let after_model_set: HashSet<&str> = after_models.iter().map(String::as_str).collect();

    let before_route_map: CatalogRouteMap<'_> = before_routes
        .iter()
        .map(|route| {
            let estimated_cost = route.estimated_reference_cost_micros();
            (
                (
                    route.model.as_str(),
                    route.provider.as_str(),
                    route.api_method.as_str(),
                ),
                (
                    route.available,
                    normalize_route_refresh_detail(&route.detail),
                    estimated_cost,
                ),
            )
        })
        .collect();
    let after_route_map: CatalogRouteMap<'_> = after_routes
        .iter()
        .map(|route| {
            let estimated_cost = route.estimated_reference_cost_micros();
            (
                (
                    route.model.as_str(),
                    route.provider.as_str(),
                    route.api_method.as_str(),
                ),
                (
                    route.available,
                    normalize_route_refresh_detail(&route.detail),
                    estimated_cost,
                ),
            )
        })
        .collect();

    let models_added = after_model_set.difference(&before_model_set).count();
    let models_removed = before_model_set.difference(&after_model_set).count();
    let mut models_added_names: Vec<String> = after_model_set
        .difference(&before_model_set)
        .map(|model| (*model).to_string())
        .collect();
    models_added_names.sort_unstable();
    let mut models_removed_names: Vec<String> = before_model_set
        .difference(&after_model_set)
        .map(|model| (*model).to_string())
        .collect();
    models_removed_names.sort_unstable();
    let routes_added = after_route_map
        .keys()
        .filter(|key| !before_route_map.contains_key(*key))
        .count();
    let routes_removed = before_route_map
        .keys()
        .filter(|key| !after_route_map.contains_key(*key))
        .count();
    let routes_changed = after_route_map
        .iter()
        .filter(|(key, value)| {
            before_route_map
                .get(*key)
                .is_some_and(|before| before != *value)
        })
        .count();

    ModelCatalogRefreshSummary {
        model_count_before: before_model_set.len(),
        model_count_after: after_model_set.len(),
        models_added,
        models_removed,
        models_added_names,
        models_removed_names,
        route_count_before: before_route_map.len(),
        route_count_after: after_route_map.len(),
        routes_added,
        routes_removed,
        routes_changed,
    }
}
