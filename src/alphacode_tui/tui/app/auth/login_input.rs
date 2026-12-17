//! Login input.
use super::*;

impl App {
    pub(in crate::alphacode_tui::tui::app) fn handle_login_input(
        &mut self,
        pending: PendingLogin,
        input: String,
    ) {
        let trimmed = input.trim();
        if trimmed == "/cancel" {
            if let Some((provider, method)) = pending.telemetry_context() {
                crate::telemetry::record_auth_cancelled(&provider, &method);
            }
            self.push_display_message(DisplayMessage::system("Login cancelled.".to_string()));
            return;
        }

        if trimmed.is_empty() {
            let help = match &pending {
                PendingLogin::AutoImportSelection { .. } => {
                    "Auto import is waiting for your selection. Reply with a to approve all, 1,3 to approve specific sources, or /cancel to abort.".to_string()
                }
                _ => "Login still in progress. Complete it in your browser, or paste the callback URL / authorization code here. Type /cancel to abort.".to_string(),
            };
            self.push_display_message(DisplayMessage::system(help));
            self.pending_login = Some(pending);
            return;
        }

        match &pending {
            PendingLogin::OpenAiAccount { .. } if !looks_like_oauth_callback_input(trimmed) => {
                self.push_display_message(DisplayMessage::system(
                    "Still waiting for the browser callback. Paste the full callback URL or query string if you want to finish manually, or keep waiting for the automatic redirect.".to_string(),
                ));
                self.pending_login = Some(pending);
                return;
            }
            PendingLogin::Antigravity { .. } if !looks_like_oauth_callback_input(trimmed) => {
                self.push_display_message(DisplayMessage::system(
                    "Still waiting for the browser callback. Paste the full callback URL or query string if you want to finish manually, or keep waiting for the automatic redirect.".to_string(),
                ));
                self.pending_login = Some(pending);
                return;
            }
            _ => {}
        }

        match pending {
            PendingLogin::ClaudeAccount {
                verifier,
                label,
                redirect_uri,
            } => {
                self.set_status_notice(format!("Login [{}]: exchanging...", label));
                let input_owned = input.clone();
                let label_clone = label.clone();
                tokio::spawn(async move {
                    match Self::claude_token_exchange(
                        verifier,
                        input_owned,
                        &label_clone,
                        redirect_uri,
                    )
                    .await
                    {
                        Ok(msg) => {
                            Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                                provider: "claude".to_string(),
                                success: true,
                                message: msg,
                            }));
                        }
                        Err(e) => {
                            Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                                provider: "claude".to_string(),
                                success: false,
                                message: format!("Claude login [{}] failed: {}", label_clone, e),
                            }));
                        }
                    }
                });
                self.push_display_message(DisplayMessage::system(format!(
                    "Exchanging authorization code for account {}...",
                    label
                )));
            }
            PendingLogin::OpenAiAccount {
                verifier,
                label,
                expected_state,
                redirect_uri,
            } => {
                self.set_status_notice(format!("Login [{}]: exchanging...", label));
                let input_owned = input.clone();
                let label_clone = label.clone();
                tokio::spawn(async move {
                    match Self::openai_token_exchange(
                        verifier,
                        input_owned,
                        Some(label_clone.clone()),
                        Some(expected_state),
                        &redirect_uri,
                    )
                    .await
                    {
                        Ok(msg) => {
                            Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                                provider: "openai".to_string(),
                                success: true,
                                message: msg,
                            }));
                        }
                        Err(e) => {
                            Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                                provider: "openai".to_string(),
                                success: false,
                                message: format!("OpenAI login [{}] failed: {}", label_clone, e),
                            }));
                        }
                    }
                });
                self.push_display_message(DisplayMessage::system(format!(
                    "Exchanging OpenAI callback for account {}...",
                    label
                )));
            }
            PendingLogin::Gemini {
                verifier,
                expected_state,
                redirect_uri,
            } => {
                self.set_status_notice("Login: exchanging...");
                let input_owned = input.clone();
                tokio::spawn(async move {
                    match crate::alphacode_base::auth::gemini::exchange_callback_input(
                        &verifier,
                        input_owned.trim(),
                        expected_state.as_deref(),
                        &redirect_uri,
                    )
                    .await
                    {
                        Ok(tokens) => {
                            let msg = if let Some(email) = tokens.email {
                                format!("Successfully logged in to Gemini! (account: {})", email)
                            } else {
                                "Successfully logged in to Gemini!".to_string()
                            };
                            Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                                provider: "gemini".to_string(),
                                success: true,
                                message: msg,
                            }));
                        }
                        Err(e) => {
                            Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                                provider: "gemini".to_string(),
                                success: false,
                                message: format!("Gemini login failed: {}", e),
                            }));
                        }
                    }
                });
                self.push_display_message(DisplayMessage::system(
                    "Exchanging Gemini callback for tokens...".to_string(),
                ));
            }
            PendingLogin::Antigravity {
                verifier,
                expected_state,
                redirect_uri,
            } => {
                self.set_status_notice("Login: exchanging...");
                let input_owned = input.clone();
                tokio::spawn(async move {
                    match Self::antigravity_token_exchange(
                        verifier,
                        input_owned,
                        Some(expected_state),
                        redirect_uri,
                    )
                    .await
                    {
                        Ok(msg) => {
                            Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                                provider: "antigravity".to_string(),
                                success: true,
                                message: msg,
                            }));
                        }
                        Err(e) => {
                            Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                                provider: "antigravity".to_string(),
                                success: false,
                                message: format!("Antigravity login failed: {}", e),
                            }));
                        }
                    }
                });
                self.push_display_message(DisplayMessage::system(
                    "Exchanging Antigravity callback for tokens...".to_string(),
                ));
            }
            PendingLogin::OrcaRouterOAuth {
                attempt,
                redirect_uri,
            } => {
                let (code, callback_state) =
                    crate::alphacode_base::auth::orcarouter::parse_callback_input(&input);
                if code.is_empty() {
                    self.push_display_message(DisplayMessage::error(
                        "No OrcaRouter authorization code found in that input. Paste the full callback URL or the code itself.".to_string(),
                    ));
                    self.pending_login = Some(PendingLogin::OrcaRouterOAuth {
                        attempt,
                        redirect_uri,
                    });
                    return;
                }
                if let Some(callback_state) = callback_state.as_deref()
                    && callback_state != attempt.state
                {
                    crate::telemetry::record_auth_failed_reason(
                        crate::alphacode_base::auth::orcarouter::PROFILE_ID,
                        "oauth",
                        "state_mismatch",
                    );
                    self.push_display_message(DisplayMessage::error(
                        "OAuth state mismatch: that callback belongs to a different login attempt. Run the login again.".to_string(),
                    ));
                    return;
                }

                self.set_status_notice("Login: exchanging...");
                let auth_base = crate::alphacode_base::auth::orcarouter::auth_base();
                tokio::spawn(async move {
                    let result = async {
                        let issued = crate::alphacode_base::auth::orcarouter::exchange_code(
                            &auth_base, &attempt, &code,
                        )
                        .await?;
                        crate::alphacode_base::auth::orcarouter::save_key(&issued.key)?;
                        Ok::<_, anyhow::Error>(issued)
                    }
                    .await;
                    let (success, message) = match result {
                        Ok(issued) => (
                            true,
                            format!(
                                "Successfully logged in to OrcaRouter! Key {} saved. Revoke it anytime at https://www.orcarouter.ai/console/authorized-apps",
                                crate::alphacode_base::auth::orcarouter::redact_key(&issued.key)
                            ),
                        ),
                        Err(err) => (false, format!("OrcaRouter login failed: {}", err)),
                    };
                    Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                        provider: crate::alphacode_base::auth::orcarouter::PROFILE_ID.to_string(),
                        success,
                        message,
                    }));
                });
                self.push_display_message(DisplayMessage::system(
                    "Exchanging the OrcaRouter authorization code for a key...".to_string(),
                ));
            }
            PendingLogin::ApiKeyProfile {
                provider_id,
                provider,
                auth_method,
                docs_url,
                env_file,
                key_name,
                default_model,
                endpoint,
                api_key_optional,
                openai_compatible_profile,
            } => {
                let key = input.trim().to_string();
                if key.is_empty() && !api_key_optional {
                    self.push_display_message(DisplayMessage::error(
                        "API key cannot be empty.".to_string(),
                    ));
                    self.pending_login = Some(PendingLogin::ApiKeyProfile {
                        provider_id,
                        provider,
                        auth_method,
                        docs_url,
                        env_file,
                        key_name,
                        default_model,
                        endpoint,
                        api_key_optional,
                        openai_compatible_profile,
                    });
                    return;
                }
                // Real API keys are never short digit strings. Users sometimes
                // type a menu number like `1` here, trying to select from a
                // numbered list shown earlier; silently saving that as the key
                // bricks the provider until they log in again (issue #496).
                if !key.is_empty() && key.len() < 8 && key.chars().all(|c| c.is_ascii_digit()) {
                    self.push_display_message(DisplayMessage::error(format!(
                        "'{}' looks like a menu selection, not an API key. This prompt is waiting for the {} API key itself. Paste the key (see {}), or type /cancel to abort.",
                        key, provider, docs_url
                    )));
                    self.pending_login = Some(PendingLogin::ApiKeyProfile {
                        provider_id,
                        provider,
                        auth_method,
                        docs_url,
                        env_file,
                        key_name,
                        default_model,
                        endpoint,
                        api_key_optional,
                        openai_compatible_profile,
                    });
                    return;
                }
                if key_name == "OPENROUTER_API_KEY" && !key.starts_with("sk-or-") {
                    self.push_display_message(DisplayMessage::system(
                        "OpenRouter keys typically start with sk-or-. Saving anyway...".to_string(),
                    ));
                }

                let resolved_openai_compatible = openai_compatible_profile
                    .map(crate::provider_catalog::resolve_openai_compatible_profile);

                // Record the key-save attempt before touching disk. This is the
                // single most important breadcrumb for issue #312 ("paste API
                // key for OpenAI-compatible/opencode silently returns to menu"):
                // it proves the input was received and which env var/file alphacode
                // tried to write, without logging the key itself.
                crate::logging::event_info(
                    "login_api_key_save_attempt",
                    vec![
                        ("provider_id", provider_id.clone()),
                        ("provider", provider.clone()),
                        ("auth_method", auth_method.clone()),
                        ("env_var", key_name.clone()),
                        ("env_file", env_file.clone()),
                        ("input_len", key.len().to_string()),
                        ("optional", api_key_optional.to_string()),
                        (
                            "openai_compatible",
                            openai_compatible_profile.is_some().to_string(),
                        ),
                    ],
                );

                let save_result: anyhow::Result<()> =
                    if let Some(resolved) = resolved_openai_compatible.as_ref() {
                        (|| {
                            if resolved.requires_api_key {
                                crate::provider_catalog::save_env_value_to_env_file(
                                    crate::provider_catalog::OPENAI_COMPAT_LOCAL_ENABLED_ENV,
                                    &resolved.env_file,
                                    None,
                                )?;
                                crate::provider_catalog::save_env_value_to_env_file(
                                    &resolved.api_key_env,
                                    &resolved.env_file,
                                    Some(key.trim()),
                                )
                            } else {
                                crate::provider_catalog::save_env_value_to_env_file(
                                    crate::provider_catalog::OPENAI_COMPAT_LOCAL_ENABLED_ENV,
                                    &resolved.env_file,
                                    Some("1"),
                                )?;
                                crate::provider_catalog::save_env_value_to_env_file(
                                    &resolved.api_key_env,
                                    &resolved.env_file,
                                    if key.trim().is_empty() {
                                        None
                                    } else {
                                        Some(key.trim())
                                    },
                                )
                            }
                        })()
                    } else if key_name == crate::subscription_catalog::ALPHACODE_API_KEY_ENV {
                        (|| {
                            let mut content = format!("{}={}\n", key_name, key);
                            if let Some(base) = crate::subscription_catalog::configured_api_base() {
                                content.push_str(&format!(
                                    "{}={}\n",
                                    crate::subscription_catalog::ALPHACODE_API_BASE_ENV,
                                    base
                                ));
                            }

                            let config_dir = crate::storage::app_config_dir()?;
                            std::fs::create_dir_all(&config_dir)?;
                            crate::platform::set_directory_permissions_owner_only(&config_dir)?;

                            let file_path = config_dir.join(&env_file);
                            std::fs::write(&file_path, content)?;
                            crate::platform::set_permissions_owner_only(&file_path)?;
                            crate::alphacode_core::env::set_var(&key_name, &key);
                            Ok(())
                        })()
                    } else if key_name == crate::provider::bedrock::API_KEY_ENV {
                        (|| {
                            Self::save_named_api_key(&env_file, &key_name, &key)?;
                            crate::provider_catalog::save_env_value_to_env_file(
                                crate::provider::bedrock::REGION_ENV,
                                &env_file,
                                Some("us-east-2"),
                            )
                        })()
                    } else if key_name == "AGENTROUTER_API_KEY" {
                        (|| {
                            Self::save_named_api_key(&env_file, &key_name, &key)?;
                            crate::alphacode_core::env::set_var(
                                "ANTHROPIC_BASE_URL",
                                "https://agentrouter.org",
                            );
                            Ok(())
                        })()
                    } else {
                        Self::save_named_api_key(&env_file, &key_name, &key)
                    };

                match save_result {
                    Ok(()) => {
                        let rotation_key = key_name
                            .rsplit_once('_')
                            .filter(|(_, suffix)| {
                                !suffix.is_empty()
                                    && suffix.bytes().all(|byte| byte.is_ascii_digit())
                            })
                            .map(|(base, _)| base)
                            .unwrap_or(&key_name);
                        crate::alphacode_provider_env::reset_api_key_rotation(
                            rotation_key,
                            &env_file,
                        );
                        crate::alphacode_base::auth::AuthStatus::invalidate_cache();
                        crate::logging::event_info(
                            "login_api_key_saved",
                            vec![
                                ("provider_id", provider_id.clone()),
                                ("provider", provider.clone()),
                                ("env_var", key_name.clone()),
                                ("env_file", env_file.clone()),
                                (
                                    "openai_compatible",
                                    openai_compatible_profile.is_some().to_string(),
                                ),
                            ],
                        );
                        if key_name == crate::provider::bedrock::API_KEY_ENV {
                            crate::provider::activation::select_initial_runtime_provider_key(
                                "bedrock",
                            );
                            if let Some(default_model) = default_model.as_deref() {
                                crate::alphacode_core::env::set_var(
                                    "ALPHACODE_BEDROCK_MODEL",
                                    default_model,
                                );
                            }
                        }

                        if let Some(profile) = openai_compatible_profile {
                            crate::provider_catalog::apply_openai_compatible_profile_env(Some(
                                profile,
                            ));
                            self.start_openai_compatible_post_login_activation(
                                profile.id.to_string(),
                                provider.clone(),
                            );
                        }

                        let guidance = if key_name
                            == crate::subscription_catalog::ALPHACODE_API_KEY_ENV
                        {
                            format!(
                                "Use /login alphacode to access curated models via your router. If the model list looks stale, run /refresh-model-list.\nDocs: {}",
                                docs_url
                            )
                        } else if let Some(resolved) = resolved_openai_compatible.as_ref() {
                            // The suggested default model is already shown in the
                            // paste prompt above, so the post-save message only
                            // needs one short line about what happens next.
                            if resolved.requires_api_key {
                                "Fetching the model catalog. Switch models anytime with /model."
                                    .to_string()
                            } else {
                                format!(
                                    "Local endpoint configured at {}. Fetching the model catalog. Switch models anytime with /model.",
                                    endpoint.as_deref().unwrap_or(resolved.api_base.as_str()),
                                )
                            }
                        } else if key_name == crate::provider::bedrock::API_KEY_ENV {
                            "You can now use /model to switch to Bedrock models. TUI onboarding saved region us-east-2; for a different region, run alphacode login --provider bedrock from a terminal.".to_string()
                        } else if key_name == "OPENROUTER_API_KEY" {
                            "You can now use /model to switch to OpenRouter models. If the model list looks stale, run /refresh-model-list.".to_string()
                        } else {
                            "API key saved. Run /refresh-model-list to refresh model discovery, then use /model to pick an accessible model.".to_string()
                        };
                        let saved_label = if let Some(resolved) =
                            resolved_openai_compatible.as_ref()
                        {
                            if resolved.requires_api_key {
                                format!("{} API key saved", provider)
                            } else if key.trim().is_empty() {
                                format!("{} local endpoint saved", provider)
                            } else {
                                format!("{} local endpoint and optional API key saved", provider)
                            }
                        } else {
                            format!("{} API key saved", provider)
                        };
                        Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                            provider: provider.clone(),
                            success: true,
                            message: format!(
                                "{}.\n\n\
                                 Stored at ~/.config/alphacode/{}.\n\
                                 {}",
                                saved_label, env_file, guidance
                            ),
                        }));
                    }
                    Err(e) => {
                        let reason = crate::alphacode_base::auth::login_diagnostics::classify_auth_failure_message(
                            &e.to_string(),
                        );
                        crate::logging::event_error(
                            "login_api_key_save_failed",
                            vec![
                                ("provider_id", provider_id.clone()),
                                ("provider", provider.clone()),
                                ("env_var", key_name.clone()),
                                ("env_file", env_file.clone()),
                                ("reason", reason.label().to_string()),
                                ("error", e.to_string()),
                            ],
                        );
                        crate::telemetry::record_auth_failed_reason(
                            &provider_id,
                            &auth_method,
                            reason.label(),
                        );
                        self.push_display_message(DisplayMessage::error(format!(
                            "Failed to save {} key: {}",
                            provider, e
                        )));
                        self.pending_login = Some(PendingLogin::ApiKeyProfile {
                            provider_id,
                            provider,
                            auth_method,
                            docs_url,
                            env_file,
                            key_name,
                            default_model,
                            endpoint,
                            api_key_optional,
                            openai_compatible_profile,
                        });
                    }
                }
            }
            PendingLogin::OpenAiCompatibleApiBase { profile } => {
                let api_base = input.trim();
                if !api_base.is_empty() {
                    let normalized = match crate::provider_catalog::normalize_api_base(api_base) {
                        Some(value) => value,
                        None => {
                            self.push_display_message(DisplayMessage::error(
                                "OpenAI-compatible API base must be https://... or http://localhost."
                                    .to_string(),
                            ));
                            self.pending_login =
                                Some(PendingLogin::OpenAiCompatibleApiBase { profile });
                            return;
                        }
                    };
                    if let Err(err) = crate::provider_catalog::save_env_value_to_env_file(
                        "ALPHACODE_OPENAI_COMPAT_API_BASE",
                        crate::provider_catalog::OPENAI_COMPAT_PROFILE.env_file,
                        Some(&normalized),
                    ) {
                        self.push_display_message(DisplayMessage::error(format!(
                            "Failed to save OpenAI-compatible API base: {}",
                            err
                        )));
                        self.pending_login =
                            Some(PendingLogin::OpenAiCompatibleApiBase { profile });
                        return;
                    }
                }
                self.start_openai_compatible_key_login(profile);
            }
            PendingLogin::AzureEndpoint => {
                let endpoint_raw = input.trim();
                let Some(endpoint) =
                    crate::alphacode_base::auth::azure::normalize_endpoint(endpoint_raw)
                else {
                    self.push_display_message(DisplayMessage::error(
                        "Invalid Azure OpenAI endpoint. Use https://<resource>.openai.azure.com or the full /openai/v1 URL."
                            .to_string(),
                    ));
                    self.pending_login = Some(PendingLogin::AzureEndpoint);
                    return;
                };
                self.push_display_message(DisplayMessage::system(
                    "Azure endpoint accepted. Now enter the Azure deployment/model name, for example gpt-4.1-nano."
                        .to_string(),
                ));
                self.set_status_notice("Login: Azure model...");
                self.pending_login = Some(PendingLogin::AzureModel { endpoint });
            }
            PendingLogin::AzureModel { endpoint } => {
                let model = input.trim().to_string();
                if model.is_empty() {
                    self.push_display_message(DisplayMessage::error(
                        "Azure deployment/model name cannot be empty.".to_string(),
                    ));
                    self.pending_login = Some(PendingLogin::AzureModel { endpoint });
                    return;
                }
                self.push_display_message(DisplayMessage::system(
                    "Authentication method:\n\n\
                     1 Microsoft Entra ID via DefaultAzureCredential, for example az login\n\
                     2 Azure OpenAI API key\n\n\
                     Enter 1 or 2 [1]."
                        .to_string(),
                ));
                self.set_status_notice("Login: Azure auth method...");
                self.pending_login = Some(PendingLogin::AzureAuthChoice { endpoint, model });
            }
            PendingLogin::AzureAuthChoice { endpoint, model } => {
                let choice = input.trim();
                let use_entra = match choice {
                    "" | "1" => true,
                    "2" => false,
                    other
                        if other.eq_ignore_ascii_case("entra")
                            || other.eq_ignore_ascii_case("oauth") =>
                    {
                        true
                    }
                    other
                        if other.eq_ignore_ascii_case("key")
                            || other.eq_ignore_ascii_case("api-key") =>
                    {
                        false
                    }
                    _ => {
                        self.push_display_message(DisplayMessage::error(
                            "Invalid auth choice. Enter 1 for Entra ID or 2 for API key."
                                .to_string(),
                        ));
                        self.pending_login =
                            Some(PendingLogin::AzureAuthChoice { endpoint, model });
                        return;
                    }
                };
                if use_entra {
                    match Self::save_azure_config(&endpoint, &model, true, None) {
                        Ok(()) => self.finish_azure_login(true),
                        Err(err) => {
                            self.push_display_message(DisplayMessage::error(format!(
                                "Failed to save Azure OpenAI configuration: {}",
                                err
                            )));
                            self.pending_login =
                                Some(PendingLogin::AzureAuthChoice { endpoint, model });
                        }
                    }
                } else {
                    self.push_display_message(DisplayMessage::system(
                        "Paste your Azure OpenAI API key, or type /cancel to abort.".to_string(),
                    ));
                    self.set_status_notice("Login: Azure API key...");
                    self.pending_login = Some(PendingLogin::AzureApiKey { endpoint, model });
                }
            }
            PendingLogin::AzureApiKey { endpoint, model } => {
                let key = input.trim().to_string();
                if key.is_empty() {
                    self.push_display_message(DisplayMessage::error(
                        "Azure OpenAI API key cannot be empty.".to_string(),
                    ));
                    self.pending_login = Some(PendingLogin::AzureApiKey { endpoint, model });
                    return;
                }
                match Self::save_azure_config(&endpoint, &model, false, Some(&key)) {
                    Ok(()) => self.finish_azure_login(false),
                    Err(err) => {
                        self.push_display_message(DisplayMessage::error(format!(
                            "Failed to save Azure OpenAI configuration: {}",
                            err
                        )));
                        self.pending_login = Some(PendingLogin::AzureApiKey { endpoint, model });
                    }
                }
            }
            PendingLogin::CursorApiKey => {
                let key = input.trim().to_string();
                if key.is_empty() {
                    self.push_display_message(DisplayMessage::error(
                        "API key cannot be empty.".to_string(),
                    ));
                    self.pending_login = Some(PendingLogin::CursorApiKey);
                    return;
                }

                match crate::alphacode_base::auth::cursor::save_api_key(&key) {
                    Ok(()) => {
                        crate::alphacode_base::auth::AuthStatus::invalidate_cache();
                        Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                            provider: "cursor".to_string(),
                            success: true,
                            message: "Cursor API key saved.\n\n\
                             Stored at ~/.config/alphacode/cursor.env.\n\
                             alphacode will use it with the native Cursor HTTPS transport."
                                .to_string(),
                        }));
                    }
                    Err(e) => {
                        let reason = crate::alphacode_base::auth::login_diagnostics::classify_auth_failure_message(
                            &e.to_string(),
                        );
                        crate::telemetry::record_auth_failed_reason(
                            "cursor",
                            "api_key",
                            reason.label(),
                        );
                        self.push_display_message(DisplayMessage::error(format!(
                            "Failed to save Cursor API key: {}",
                            e
                        )));
                        self.pending_login = Some(PendingLogin::CursorApiKey);
                    }
                }
            }
            PendingLogin::Copilot => {
                self.push_display_message(DisplayMessage::system(
                    "Copilot login is waiting for browser authorization.\n\
                     Complete the login in your browser, or type /cancel to abort."
                        .to_string(),
                ));
                self.pending_login = Some(PendingLogin::Copilot);
            }
            PendingLogin::AutoImportSelection { candidates } => {
                let selected = match crate::external_auth::parse_external_auth_review_selection(
                    &input,
                    candidates.len(),
                ) {
                    Ok(selected) => selected,
                    Err(err) => {
                        self.push_display_message(DisplayMessage::error(err.to_string()));
                        self.pending_login = Some(PendingLogin::AutoImportSelection { candidates });
                        return;
                    }
                };

                self.set_status_notice("Login: importing approved sources...");
                tokio::spawn(async move {
                    match crate::external_auth::run_external_auth_auto_import_candidates(
                        &candidates,
                        &selected,
                    )
                    .await
                    {
                        Ok(outcome) => {
                            // Auto-import bypasses the manual `pending_login`
                            // telemetry path, so record `auth_success` for each
                            // imported provider to keep the activation funnel
                            // accurate.
                            for (provider, method) in &outcome.imported_auth_labels {
                                crate::telemetry::record_auth_success(provider, method);
                            }
                            Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                                provider: "auto-import".to_string(),
                                success: outcome.imported > 0,
                                message: outcome.render_markdown(),
                            }));
                        }
                        Err(err) => {
                            Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                                provider: "auto-import".to_string(),
                                success: false,
                                message: format!("Auto import failed: {}", err),
                            }));
                        }
                    }
                });
            }
        }
    }
}

pub(super) fn looks_like_oauth_callback_input(input: &str) -> bool {
    let input = input.trim();
    input.starts_with("http://")
        || input.starts_with("https://")
        || input.starts_with('?')
        || input.contains("code=")
        || input.contains("state=")
}

pub(super) fn antigravity_input_requires_state_validation(
    input: &str,
    expected_state: Option<&str>,
) -> bool {
    expected_state.is_some() && looks_like_oauth_callback_input(input)
}
