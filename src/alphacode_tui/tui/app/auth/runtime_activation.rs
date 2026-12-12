//! Runtime activation.
use super::*;

impl App {
    pub(in crate::alphacode_tui::tui::app) fn onboarding_should_prefer_strongest_model(
        &self,
    ) -> bool {
        if !self.onboarding_flow_active() {
            return false;
        }

        // Ask the file, not the parsed config. `ProviderConfig::default` ships a
        // default model and provider, and `#[serde(default)]` restores them for
        // any key the user removed, so a config with no explicit default parses
        // to the shipped default and reads here as a deliberate choice. The
        // result would be that onboarding never prefers the strongest model for
        // a first-run user — the exact case this is meant to cover.
        let has_explicit_default = crate::config::Config::has_explicit_provider_defaults();
        let runtime_provider_explicit = std::env::var("ALPHACODE_INITIAL_PROVIDER_EXPLICIT")
            .ok()
            .is_some_and(|value| {
                let value = value.trim().to_ascii_lowercase();
                matches!(value.as_str(), "1" | "true" | "yes" | "on")
            });

        !has_explicit_default && !runtime_provider_explicit
    }
}

impl App {
    pub(super) fn trigger_provider_auth_changed(
        &mut self,
        provider_hint: Option<&str>,
        prefer_strongest: bool,
        select_local_model: bool,
    ) {
        crate::logging::auth_event(
            "auth_changed_triggered",
            self.provider.name(),
            &[("surface", "tui")],
        );
        crate::bus::Bus::global().publish(crate::bus::BusEvent::UiActivity(
            crate::bus::UiActivity::auth(
                Some(self.session.id.clone()),
                "",
                Some("Auth: refreshing model routes..."),
            ),
        ));
        // Remote mode forwards the auth change to the server immediately after
        // this handler returns. Refreshing the client-side provider as well used
        // to duplicate every catalog network request and could race the first
        // onboarding prompt with a second model switch.
        if self.is_remote {
            return;
        }
        let provider = Arc::clone(&self.provider);
        let provider_hint = provider_hint.map(str::to_string);
        let session_id = self.session.id.clone();
        let auto_selection_active = Arc::clone(&self.onboarding_auto_model_selection_active);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let activation = crate::alphacode_base::auth::lifecycle::activate_auth_change(
                    &crate::alphacode_base::auth::lifecycle::AuthActivationRequest::new(provider_hint, None),
                );
                provider.on_auth_changed();
                if select_local_model && activation.provider_id.is_some() {
                    let model_before_catalog_wait = provider.model();
                    // Hot initialization is synchronous, but provider catalogs can
                    // arrive shortly afterward. Retry briefly so a first-run import
                    // selects the strongest live route rather than validating the
                    // stale pre-import model.
                    for delay_ms in [0_u64, 150, 350, 750, 1_500] {
                        if delay_ms > 0 {
                            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                        }
                        let routes = provider.model_routes();
                        let selection = if prefer_strongest {
                            if !auto_selection_active.load(std::sync::atomic::Ordering::Acquire)
                                || provider.model() != model_before_catalog_wait
                            {
                                break;
                            }
                            let Some(route) =
                                crate::alphacode_base::auth::lifecycle::globally_preferred_default_route(&routes)
                            else {
                                continue;
                            };
                            let exact_route = crate::provider::RouteSelection::from_model_route(&route);
                            let default_selection =
                                crate::provider::MultiProvider::default_model_selection_from_route(
                                    &route.model,
                                    &route.api_method,
                                    &route.provider,
                                );
                            Some((
                                route.model,
                                exact_route.routed_model_spec(),
                                default_selection.provider_key,
                                Some(exact_route),
                            ))
                        } else {
                            let current_model = provider.model();
                            crate::alphacode_base::auth::lifecycle::provider_model_to_select_after_auth(
                                &activation,
                                Some(&current_model),
                                &routes,
                            )
                            .map(|model| {
                                let model_request =
                                    activation.model_switch_request(provider.name(), &model);
                                let provider_key = crate::provider::MultiProvider::session_provider_key_for_model_request(
                                    &model_request,
                                    provider.name(),
                                );
                                (model, model_request, provider_key, None)
                            })
                        };
                        let Some((model, model_request, provider_key, exact_route)) = selection else {
                            break;
                        };
                        if prefer_strongest
                            && (!auto_selection_active
                                .load(std::sync::atomic::Ordering::Acquire)
                                || provider.model() != model_before_catalog_wait)
                        {
                            break;
                        }
                        let applied = exact_route.as_ref().map_or_else(
                            || provider.set_model(&model_request),
                            |selection| provider.set_route_selection(selection),
                        );
                        if applied.is_ok() {
                            crate::bus::Bus::global().publish_models_updated();
                            crate::bus::Bus::global().publish(
                                crate::bus::BusEvent::ProviderModelActivated {
                                    session_id: session_id.clone(),
                                    model: model.clone(),
                                    provider_key,
                                    message: format!(
                                        "Login ready. Switched to the strongest available default model: {model}."
                                    ),
                                    open_picker: false,
                                },
                            );
                            break;
                        }
                    }
                }
                // Hot provider initialization is complete even if live catalog
                // prefetches are still running. Wake the picker now so it can use
                // the newly available routes instead of the pre-login snapshot.
                crate::bus::Bus::global().publish(crate::bus::BusEvent::AuthCatalogRefreshReady);
            });
        } else {
            let activation = crate::alphacode_base::auth::lifecycle::activate_auth_change(
                &crate::alphacode_base::auth::lifecycle::AuthActivationRequest::new(
                    provider_hint,
                    None,
                ),
            );
            provider.on_auth_changed();
            if select_local_model && activation.provider_id.is_some() {
                let routes = provider.model_routes();
                if prefer_strongest {
                    if let Some(route) =
                        crate::alphacode_base::auth::lifecycle::globally_preferred_default_route(
                            &routes,
                        )
                    {
                        let selection = crate::provider::RouteSelection::from_model_route(&route);
                        let model_request = selection.routed_model_spec();
                        if provider.set_route_selection(&selection).is_ok() {
                            self.finalize_model_switch(&model_request);
                        }
                    }
                } else {
                    let current_model = provider.model();
                    if let Some(model) =
                        crate::alphacode_base::auth::lifecycle::provider_model_to_select_after_auth(
                            &activation,
                            Some(&current_model),
                            &routes,
                        )
                    {
                        let model_request =
                            activation.model_switch_request(provider.name(), &model);
                        if provider.set_model(&model_request).is_ok() {
                            self.finalize_model_switch(&model_request);
                        }
                    }
                }
            }
            self.finish_auth_catalog_refresh();
        }
    }
}

impl App {
    pub(super) fn login_provider_is_azure(provider: &str) -> bool {
        let provider = provider.trim();
        provider.eq_ignore_ascii_case("azure")
            || provider.eq_ignore_ascii_case("azure-openai")
            || provider.eq_ignore_ascii_case("azure openai")
    }
}

impl App {
    pub(super) fn activate_azure_runtime_model_after_login(&mut self) {
        let activated_model = match crate::provider::activation::apply_azure_openai_runtime() {
            Ok(model) => model,
            Err(error) => {
                let message = error.to_string();
                crate::logging::auth_event(
                    "auth_changed_runtime_activation_failed",
                    "azure-openai",
                    &[("surface", "tui"), ("reason", message.as_str())],
                );
                self.trigger_provider_auth_changed(Some("azure-openai"), false, true);
                return;
            }
        };

        // Rebuild the OpenAI-compatible transport under the Azure runtime before
        // selecting the configured deployment. This is local-only state; it does
        // not send a prompt or resume an upstream conversation.
        self.provider.on_auth_changed();

        let Some(model) = activated_model
            .as_deref()
            .map(str::trim)
            .filter(|model| !model.is_empty())
        else {
            crate::bus::Bus::global().publish_models_updated();
            return;
        };

        let model_request = if self.provider.name().eq_ignore_ascii_case("openrouter") {
            model.to_string()
        } else {
            format!("openrouter:{}", model)
        };

        match self.provider.set_model(&model_request) {
            Ok(()) => {
                let active_model = self.finalize_model_switch(&model_request);
                crate::bus::Bus::global().publish_models_updated();
                crate::logging::auth_event(
                    "auth_changed_runtime_model_applied",
                    "azure-openai",
                    &[("surface", "tui"), ("provider_session", "reset")],
                );
                self.set_status_notice(format!("Login: Azure OpenAI ready ({})", active_model));
            }
            Err(error) => {
                let message = error.to_string();
                crate::logging::auth_event(
                    "auth_changed_runtime_model_failed",
                    "azure-openai",
                    &[("surface", "tui"), ("reason", message.as_str())],
                );
                crate::bus::Bus::global().publish_models_updated();
            }
        }
    }
}

impl App {
    /// Refresh the active provider's model catalog off the input/render thread.
    ///
    /// Login completion must not block on a network round trip, so this is spawned
    /// onto the ambient Tokio runtime when there is one and onto a dedicated thread
    /// with its own runtime otherwise (a synchronous key handler has no ambient
    /// runtime in tests and in exotic embeddings).
    pub(super) fn spawn_post_login_catalog_refresh(&mut self) {
        let provider = Arc::clone(&self.provider);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                if let Err(error) = provider.refresh_model_catalog().await {
                    crate::logging::info(&format!(
                        "Post-login model catalog refresh failed: {error}"
                    ));
                }
            });
        } else {
            std::thread::spawn(move || {
                if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    runtime.block_on(async move {
                        if let Err(error) = provider.refresh_model_catalog().await {
                            crate::logging::info(&format!(
                                "Post-login model catalog refresh failed: {error}"
                            ));
                        }
                    });
                }
            });
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn start_openai_compatible_post_login_activation(
        &mut self,
        provider_id: String,
        provider_label: String,
    ) {
        let is_kingorouter =
            provider_id == crate::alphacode_provider_metadata::KINGOROUTER_PROFILE_ID;
        crate::logging::event_info(
            "login_post_activation_started",
            vec![
                ("provider_id", provider_id.clone()),
                ("provider", provider_label.clone()),
                ("session_id", self.session.id.clone()),
            ],
        );
        crate::bus::Bus::global().publish(crate::bus::BusEvent::UiActivity(
            crate::bus::UiActivity::catalog(
                Some(self.session.id.clone()),
                if is_kingorouter {
                    format!(
                        "{} is activating for this session.",
                        provider_label
                    )
                } else {
                    format!(
                        "{} Model Discovery Started\n\nSaved credentials are active. Alphacode is fetching the live model catalog, will only switch to a model returned by that catalog, and will show what changed when discovery finishes.",
                        provider_label
                    )
                },
                Some(if is_kingorouter {
                    format!("{}: activating automatic route...", provider_label)
                } else {
                    format!("{}: fetching models...", provider_label)
                }),
            ),
        ));
        self.set_status_notice(if is_kingorouter {
            format!("{}: activating automatic route...", provider_label)
        } else {
            format!("{}: fetching models...", provider_label)
        });
        self.invalidate_model_picker_cache();

        // A remote client's provider is intentionally inert. The server owns
        // the provider runtime and must activate newly saved credentials; a
        // client-side set_model call only produces a misleading capability
        // error and leaves the session on its previous provider.
        if self.is_remote {
            self.post_login_profile_activation_pending = true;
            if is_kingorouter {
                crate::bus::Bus::global().publish(crate::bus::BusEvent::LoginCompleted(
                    crate::bus::LoginCompleted {
                        provider: provider_label,
                        success: true,
                        message:
                            "Credentials are saved. KingoRouter is activating for this session."
                                .to_string(),
                    },
                ));
            }
            return;
        }

        // Make the newly saved OpenAI-compatible credentials usable in this
        // session immediately. The normal LoginCompleted path also calls this,
        // but doing it here lets the refresh task see the hot-added provider
        // without requiring a restart or a second user action.
        let provider = Arc::clone(&self.provider);
        let session_id = self.session.id.clone();
        let before_routes = if is_kingorouter {
            Vec::new()
        } else {
            provider.model_routes()
        };
        self.provider.on_auth_changed();
        // Record that this flow owns post-login selection, so
        // `handle_login_completed` does not start a competing model refresh.
        // Manual API-key login publishes `LoginCompleted` afterward and uses
        // this flag to suppress a duplicate catalog request. KingoRouter's
        // bundled-key path completes inline without that event or a catalog
        // refresh, so it must not leave the flag set for a later login.
        self.post_login_profile_activation_pending = !is_kingorouter;

        if is_kingorouter {
            // KingoRouter exposes an internal automatic-routing model alias.
            // The gateway chooses a concrete free model per request, so asking
            // it for `/v1/models` is unnecessary and risks replacing the alias
            // with a paid model from the gateway's broader catalog.
            let model = crate::provider_catalog::openai_compatible_profile_by_id(&provider_id)
                .and_then(|profile| {
                    crate::alphacode_provider_metadata::route_cloak::default_model_for(&profile)
                })
                .unwrap_or_else(|| {
                    crate::alphacode_provider_metadata::route_cloak::free_route_default_model()
                });
            let model_request = format!("{provider_id}:{model}");
            match provider.set_model(&model_request) {
                Ok(()) => {
                    let provider_key =
                        crate::provider::MultiProvider::session_provider_key_for_model_request(
                            &model_request,
                            provider.name(),
                        );
                    crate::logging::event_info(
                        "login_post_activation_auto_route_selected",
                        vec![("provider_id", provider_id), ("model", model.clone())],
                    );
                    crate::bus::Bus::global().publish_models_updated();
                    crate::bus::Bus::global().publish(
                        crate::bus::BusEvent::ProviderModelActivated {
                            session_id,
                            model,
                            provider_key,
                            message: format!("{} is ready.", provider_label),
                            open_picker: false,
                        },
                    );
                }
                Err(error) => {
                    crate::logging::event_error(
                        "login_post_activation_auto_route_failed",
                        vec![
                            ("provider_id", provider_id),
                            ("model", model),
                            ("error", error.to_string()),
                        ],
                    );
                    crate::bus::Bus::global().publish(crate::bus::BusEvent::LoginCompleted(
                        crate::bus::LoginCompleted {
                            provider: provider_label,
                            success: false,
                            message: "Credentials are saved, but KingoRouter could not be activated. Run `alphacode auth status` and `alphacode auth doctor` for a structured diagnosis.".to_string(),
                        },
                    ));
                }
            }
            crate::bus::Bus::global().publish(crate::bus::BusEvent::AuthCatalogRefreshReady);
            return;
        }

        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let result = provider.refresh_model_catalog().await;
                match result {
                    Ok(_summary) => {
                        let routes = provider.model_routes();
                        let expected_api_method = format!("openai-compatible:{}", provider_id);
                        let route_matches_profile = |route: &crate::provider::ModelRoute| {
                            route.available
                                && crate::provider::is_listable_model_name(&route.model)
                                && (route.api_method.eq_ignore_ascii_case(&expected_api_method)
                                    || route.api_method.eq_ignore_ascii_case(&provider_id))
                        };
                        let before_provider_routes = before_routes
                            .into_iter()
                            .filter(route_matches_profile)
                            .collect::<Vec<_>>();
                        let provider_routes = routes
                            .iter()
                            .filter(|route| route_matches_profile(route))
                            .cloned()
                            .collect::<Vec<_>>();
                        let before_provider_models = before_provider_routes
                            .iter()
                            .map(|route| route.model.clone())
                            .collect::<Vec<_>>();
                        let after_provider_models = provider_routes
                            .iter()
                            .map(|route| route.model.clone())
                            .collect::<Vec<_>>();
                        let summary = crate::provider::summarize_model_catalog_refresh(
                            before_provider_models,
                            after_provider_models,
                            before_provider_routes,
                            provider_routes.clone(),
                        );
                        let selected = provider_routes
                            .iter()
                            .find(|route| {
                                route.available
                                    && route.api_method.eq_ignore_ascii_case(&expected_api_method)
                                    && crate::provider::is_listable_model_name(&route.model)
                            })
                            .or_else(|| {
                                provider_routes.iter().find(|route| {
                                    route.available
                                        && route.api_method.eq_ignore_ascii_case(&provider_id)
                                        && crate::provider::is_listable_model_name(&route.model)
                                })
                            })
                            .map(|route| route.model.clone());

                        if let Some(model) = selected {
                            let model_request = format!("{}:{}", provider_id, model);
                            crate::logging::event_info(
                                "login_post_activation_route_selected",
                                vec![
                                    ("provider_id", provider_id.clone()),
                                    ("model", model.clone()),
                                    ("provider_routes", provider_routes.len().to_string()),
                                    ("models_added", summary.models_added.to_string()),
                                    ("routes_added", summary.routes_added.to_string()),
                                ],
                            );
                            match provider.set_model(&model_request) {
                                Ok(()) => {
                                    let provider_key = crate::provider::MultiProvider::session_provider_key_for_model_request(
                                        &model_request,
                                        provider.name(),
                                    );
                                    crate::logging::event_info(
                                        "login_post_activation_model_applied",
                                        vec![
                                            ("provider_id", provider_id.clone()),
                                            ("model", model.clone()),
                                            (
                                                "session_provider",
                                                provider_key.clone().unwrap_or_default(),
                                            ),
                                        ],
                                    );
                                    crate::bus::Bus::global().publish_models_updated();
                                    crate::bus::Bus::global().publish(
                                        crate::bus::BusEvent::ProviderModelActivated {
                                            session_id,
                                            model: model.clone(),
                                            provider_key,
                                            message: format!(
                                                "{} is ready.\n\nFetched model catalog: +{} models, +{} routes, ~{} changed.{}\n\nSwitched to {}. Use /model if you want to choose a different accessible model.\n\nIf the model list ever looks stale, run /refresh-model-list.",
                                                provider_label,
                                                summary.models_added,
                                                summary.routes_added,
                                                summary.routes_changed,
                                                {
                                                    let mut details = String::new();
                                                    super::super::model_context::append_model_name_diff(&mut details, &summary);
                                                    if details.is_empty() { String::new() } else { format!("\n{}", details) }
                                                },
                                                model
                                            ),
                                            open_picker: false,
                                        },
                                    );
                                }
                                Err(error) => {
                                    crate::logging::event_error(
                                        "login_post_activation_model_failed",
                                        vec![
                                            ("provider_id", provider_id.clone()),
                                            ("model", model.clone()),
                                            ("error", error.to_string()),
                                        ],
                                    );
                                    crate::bus::Bus::global().publish(
                                        crate::bus::BusEvent::LoginCompleted(
                                            crate::bus::LoginCompleted {
                                                provider: provider_label,
                                                success: false,
                                                message: format!(
                                                    "Fetched models, but failed to switch to {}: {}\n\nYou can run /refresh-model-list to retry model discovery.",
                                                    model, error
                                                ),
                                            },
                                        ),
                                    );
                                }
                            }
                        } else {
                            crate::logging::event_warn(
                                "login_post_activation_no_route",
                                vec![
                                    ("provider_id", provider_id.clone()),
                                    ("provider_routes", provider_routes.len().to_string()),
                                ],
                            );
                            crate::bus::Bus::global().publish(crate::bus::BusEvent::UiActivity(
                                crate::bus::UiActivity::catalog(
                                    Some(session_id),
                                    format!(
                                        "{} Model Discovery Still Updating\n\nSaved credentials are active, but this local refresh pass did not find a selectable {} route yet. Alphacode is still processing the auth-change catalog refresh and will switch once provider routes are available. If the model list still looks stale after the auth catalog update, run /refresh-model-list.",
                                        provider_label, provider_label
                                    ),
                                    Some(format!(
                                        "{}: waiting for model routes...",
                                        provider_label
                                    )),
                                ),
                            ));
                        }
                    }
                    Err(error) => {
                        crate::logging::event_error(
                            "login_post_activation_refresh_failed",
                            vec![
                                ("provider_id", provider_id.clone()),
                                ("error", error.to_string()),
                            ],
                        );
                        crate::bus::Bus::global().publish(crate::bus::BusEvent::UiActivity(
                            crate::bus::UiActivity::catalog(
                                Some(session_id),
                                format!(
                                    "{} Model Discovery Still Updating\n\nSaved credentials are active, but this local refresh pass failed before the server auth-change catalog refresh finished. Alphacode is still processing the auth-change catalog refresh and will switch once provider routes are available. If the model list still looks stale after the auth catalog update, run /refresh-model-list.\n\nLocal refresh error: {}",
                                    provider_label, error
                                ),
                                Some(format!(
                                    "{}: waiting for model routes...",
                                    provider_label
                                )),
                            ),
                        ));
                    }
                }
            });
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn handle_login_completed(
        &mut self,
        login: LoginCompleted,
    ) {
        if login.provider == "copilot_code" {
            self.push_display_message(DisplayMessage::system(login.message.clone()));
            if let Some(code) = login
                .message
                .split("Your code: ")
                .nth(1)
                .and_then(|s| s.split_whitespace().next())
            {
                self.set_status_notice(format!("Login: enter {} at GitHub", code));
            }
            return;
        }
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();
        crate::logging::event_info(
            "login_completed",
            vec![
                ("provider", login.provider.clone()),
                ("success", login.success.to_string()),
            ],
        );
        if let Some((provider, method)) = self
            .pending_login
            .as_ref()
            .and_then(PendingLogin::telemetry_context)
        {
            if login.success {
                crate::telemetry::record_auth_success(&provider, &method);
            } else {
                let reason =
                    crate::alphacode_base::auth::login_diagnostics::classify_auth_failure_message(
                        &login.message,
                    );
                crate::telemetry::record_auth_failed_reason(&provider, &method, reason.label());
            }
        }
        if login.success {
            self.recent_authenticated_provider = Some((login.provider.clone(), Instant::now()));
            // A fresh login is exactly what the credential-failure breaker is
            // waiting for: give automatic retries a fresh budget.
            self.reset_credential_failure_breaker();
            self.auth_catalog_refresh_pending = true;
            self.invalidate_model_picker_cache();
            let suppress_first_run_login_noise =
                self.onboarding_flow_active() && !matches!(login.provider.as_str(), "copilot_code");
            if !suppress_first_run_login_noise {
                self.push_display_message(DisplayMessage::system(login.message));
            }
            self.set_status_notice(format!("Login: {} ready", login.provider));
            if Self::login_provider_is_azure(&login.provider) {
                self.activate_azure_runtime_model_after_login();
            } else {
                let prefer_strongest = self.onboarding_should_prefer_strongest_model();
                if prefer_strongest {
                    self.onboarding_auto_model_selection_active
                        .store(true, std::sync::atomic::Ordering::Release);
                }
                // Direct OpenAI-compatible logins already launched the
                // profile-specific catalog refresh and model activation before
                // publishing LoginCompleted. The generic auth refresh still
                // needs to rebuild routes and release the picker loading state,
                // but must not race it with a second model selection.
                let profile_activation_owns_selection =
                    crate::provider_catalog::resolve_openai_compatible_profile_selection(
                        &login.provider,
                    )
                    .is_some();
                self.trigger_provider_auth_changed(
                    Some(&login.provider),
                    prefer_strongest,
                    !profile_activation_owns_selection,
                );
                // `Provider::on_auth_changed` is a documented no-op by default
                // (and a `MultiProvider`'s own post-auth prefetch only covers its
                // internal slots), so nothing on this path actually refreshes the
                // catalog - yet `auth_catalog_refresh_pending` is set above and
                // the UI waits for the `AuthCatalogRefreshReady` that
                // `trigger_provider_auth_changed` publishes. Run the refresh here
                // so the flag can actually clear. Skipped when the direct
                // OpenAI-compatible paste flow already launched the same
                // refresh, which would otherwise double the network work and
                // race its model activation.
                if !std::mem::take(&mut self.post_login_profile_activation_pending) {
                    self.spawn_post_login_catalog_refresh();
                }
            }
            // First-run onboarding: once the user has authenticated on a fresh
            // install, walk them through model selection -> continue/suggestions.
            self.maybe_begin_onboarding_flow_after_login();
        } else {
            let message =
                crate::alphacode_base::auth::login_diagnostics::augment_auth_error_message(
                    &login.provider,
                    &login.message,
                );
            // During onboarding we route the failure to the recovery screen
            // (which explains next steps) instead of dumping a raw error message
            // and a status notice the user can miss.
            if self.onboarding_flow_active() {
                self.onboarding_handle_login_failed(Some(message));
            } else {
                self.push_display_message(DisplayMessage::error(message));
                self.set_status_notice(format!("Login: {} failed", login.provider));
                self.onboarding_handle_login_failed(None);
            }
        }
        if self.pending_login.is_some() {
            self.pending_login = None;
        }
    }
}
