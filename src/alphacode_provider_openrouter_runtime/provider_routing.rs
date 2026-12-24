//! Provider routing.
use super::*;

impl OpenRouterProvider {
    /// Parse provider routing configuration from environment variables
    pub(super) fn parse_provider_routing() -> ProviderRouting {
        crate::alphacode_provider_openrouter::parse_provider_routing_from_env()
    }
}

impl OpenRouterProvider {
    pub(super) fn set_explicit_pin(&self, model: &str, provider: ParsedProvider) {
        let mut pin = self
            .provider_pin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *pin = Some(ProviderPin {
            model: model.to_string(),
            provider: provider.name,
            source: PinSource::Explicit,
            allow_fallbacks: provider.allow_fallbacks,
            last_cache_read: None,
        });
    }
}

impl OpenRouterProvider {
    pub(super) fn clear_pin_if_model_changed(&self, model: &str, clear_explicit: bool) {
        let mut pin = self
            .provider_pin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = pin.as_ref() {
            let should_clear = existing.model != model
                || (clear_explicit && existing.source == PinSource::Explicit);
            if should_clear {
                *pin = None;
            }
        }
    }
}

impl OpenRouterProvider {
    pub fn explicit_provider_pin_for_current_model(&self) -> Option<String> {
        if !self.supports_provider_features {
            return None;
        }

        let model = self.model.try_read().ok()?.clone();
        self.provider_pin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .filter(|pin| pin.model == model && pin.source == PinSource::Explicit)
            .map(|pin| pin.provider.clone())
    }
}

impl OpenRouterProvider {
    pub(super) fn rank_providers_from_endpoints(endpoints: &[EndpointInfo]) -> Vec<String> {
        crate::alphacode_provider_openrouter::rank_providers_from_endpoints(endpoints)
    }
}

impl OpenRouterProvider {
    pub(super) async fn effective_routing(&self, model: &str) -> ProviderRouting {
        if !self.supports_provider_features {
            return ProviderRouting::default();
        }

        let base = self.provider_routing.read().await.clone();
        let pin = self
            .provider_pin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();

        if let Some(pin) = pin
            && pin.model == model
        {
            // Once OpenRouter has actually served a request for this model from a
            // concrete provider, stick to that provider for the rest of the
            // session. Re-selecting a provider per request would route to a
            // backend with a cold KV cache, so we pin the observed provider and
            // disable fallbacks to keep prompt-prefix caching warm.
            let use_pin = match pin.source {
                PinSource::Explicit => true,
                // Honor an explicit user-configured order only when the user
                // actively narrowed routing themselves; otherwise the observed
                // session provider wins so the cache stays warm.
                PinSource::Observed => base.order.is_none(),
            };

            if use_pin {
                let mut routing = base.clone();
                routing.order = Some(vec![pin.provider.clone()]);
                // Pin hard: an explicit pin honors its own fallback preference,
                // an observed (session) pin always disables fallbacks so every
                // turn reuses the same upstream provider and its KV cache.
                match pin.source {
                    PinSource::Explicit if pin.allow_fallbacks => {}
                    _ => routing.allow_fallbacks = false,
                }
                return routing;
            }
        }

        if base.order.is_some() {
            return base;
        }

        let ranked = {
            let mut endpoints = load_endpoints_disk_cache(model).or_else(|| {
                let cache = self.endpoints_cache.try_read().ok()?;
                cache.get(model).map(|(_, eps)| eps.clone())
            });

            // Fetch endpoints from API if no cache available
            if endpoints.is_none()
                && let Ok(fetched) = self.fetch_endpoints(model).await
                && !fetched.is_empty()
            {
                endpoints = Some(fetched);
            }

            Self::rank_providers_from_endpoints(&endpoints.unwrap_or_default())
        };
        if !ranked.is_empty() {
            let mut routing = base.clone();
            routing.order = Some(ranked);
            return routing;
        }

        if Self::is_kimi_model(model) {
            let mut routing = base.clone();
            routing.order = Some(
                KIMI_FALLBACK_PROVIDERS
                    .iter()
                    .map(|p| (*p).to_string())
                    .collect(),
            );
            routing.allow_fallbacks = false;
            return routing;
        }

        let mut routing = base.clone();
        if routing.sort.is_none() {
            routing.sort = Some("throughput".to_string());
        }
        routing
    }
}

impl OpenRouterProvider {
    /// Set provider routing at runtime
    pub async fn set_provider_routing(&self, routing: ProviderRouting) {
        if !self.supports_provider_features {
            return;
        }
        let mut current = self.provider_routing.write().await;
        *current = routing;
    }
}

impl OpenRouterProvider {
    /// Get current provider routing
    pub async fn get_provider_routing(&self) -> ProviderRouting {
        self.provider_routing.read().await.clone()
    }
}

impl OpenRouterProvider {
    /// Return the currently preferred provider for display.
    /// Returns the pinned provider if set, otherwise the top-ranked provider from endpoint data.
    pub fn preferred_provider(&self) -> Option<String> {
        if !self.supports_provider_features {
            return None;
        }

        let model = self.model.try_read().ok()?.clone();

        // Check pin first
        let pin = self
            .provider_pin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(ref pin) = *pin
            && pin.model == model
        {
            return Some(pin.provider.clone());
        }

        // Check explicit routing
        if let Ok(routing) = self.provider_routing.try_read()
            && let Some(ref order) = routing.order
            && let Some(first) = order.first()
        {
            return Some(first.clone());
        }

        // Fall back to ranked endpoint data
        let endpoints = load_endpoints_disk_cache(&model).or_else(|| {
            self.endpoints_cache
                .try_read()
                .ok()?
                .get(&model)
                .map(|(_, eps)| eps.clone())
        });

        if let Some(ref eps) = endpoints {
            let ranked = Self::rank_providers_from_endpoints(eps);
            if let Some(first) = ranked.into_iter().next() {
                return Some(first);
            }
        }

        // For Kimi models, use the hardcoded fallback order
        if Self::is_kimi_model(&model) {
            return KIMI_FALLBACK_PROVIDERS.first().map(|s| s.to_string());
        }

        None
    }
}

impl OpenRouterProvider {
    /// Memory-only provider autocomplete: reads only the in-memory endpoint
    /// cache and never touches disk or schedules a refresh.
    pub fn available_providers_for_model_in_memory(&self, model: &str) -> Vec<String> {
        if !self.supports_provider_features {
            return Vec::new();
        }
        let mut providers: Vec<String> = self
            .endpoints_cache
            .try_read()
            .ok()
            .and_then(|cache| {
                cache.get(model).map(|(_, endpoints)| {
                    endpoints.iter().map(|e| e.provider_name.clone()).collect()
                })
            })
            .unwrap_or_default();
        providers.sort();
        providers.dedup();
        providers
    }

    /// Return a list of known/observed providers for a model (for autocomplete).
    pub fn available_providers_for_model(&self, model: &str) -> Vec<String> {
        if !self.supports_provider_features {
            return Vec::new();
        }

        let mut providers: Vec<String> = Vec::new();

        if let Some(endpoints) = load_endpoints_disk_cache(model) {
            providers.extend(endpoints.into_iter().map(|e| e.provider_name));
        } else if let Ok(cache) = self.endpoints_cache.try_read()
            && let Some((_, endpoints)) = cache.get(model)
        {
            providers.extend(endpoints.iter().map(|e| e.provider_name.clone()));
        }

        if providers.is_empty() {
            self.maybe_schedule_endpoint_refresh(
                model,
                None,
                "provider autocomplete cache miss",
                false,
            );
            providers = known_providers();
        } else if let Some((_, age)) = load_endpoints_disk_cache_public(model) {
            self.maybe_schedule_endpoint_refresh(
                model,
                Some(age),
                "provider autocomplete stale cache",
                false,
            );
        }

        providers.sort();
        providers.dedup();
        providers
    }
}

impl OpenRouterProvider {
    /// Return provider details from cached endpoints data (sync, no network).
    pub fn provider_details_for_model(&self, model: &str) -> Vec<(String, String)> {
        if !self.supports_provider_features {
            return Vec::new();
        }

        // Try endpoints disk cache first (has pricing, uptime, cache info)
        if let Some(endpoints) = load_endpoints_disk_cache(model) {
            if let Some((_, age)) = load_endpoints_disk_cache_public(model) {
                self.maybe_schedule_endpoint_refresh(
                    model,
                    Some(age),
                    "provider details stale cache",
                    false,
                );
            }
            return endpoints
                .iter()
                .map(|e| (e.provider_name.clone(), e.detail_string()))
                .collect();
        }

        // Try in-memory endpoints cache
        if let Ok(cache) = self.endpoints_cache.try_read()
            && let Some((_, endpoints)) = cache.get(model)
        {
            return endpoints
                .iter()
                .map(|e| (e.provider_name.clone(), e.detail_string()))
                .collect();
        }

        self.maybe_schedule_endpoint_refresh(model, None, "provider details cache miss", false);

        Vec::new()
    }
}
