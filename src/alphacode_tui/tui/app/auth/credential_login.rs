//! Credential login.
use super::*;

impl App {
    pub(super) fn start_openrouter_login(&mut self) {
        self.start_api_key_login(
            "OpenRouter",
            "https://openrouter.ai/keys",
            "openrouter.env",
            "OPENROUTER_API_KEY",
            None,
            None,
            false,
            None,
        );
    }
}

impl App {
    pub(super) fn start_bedrock_login(&mut self) {
        self.start_api_key_login(
            "AWS Bedrock",
            "https://console.aws.amazon.com/bedrock/home#/api-keys",
            crate::provider::bedrock::ENV_FILE,
            crate::provider::bedrock::API_KEY_ENV,
            Some("us.amazon.nova-micro-v1:0"),
            Some(
                "Region: us-east-2 (default for TUI onboarding; use CLI login for another region)",
            ),
            false,
            None,
        );
    }
}

impl App {
    pub(super) fn start_openai_api_key_login(&mut self) {
        self.start_api_key_login(
            "OpenAI API",
            "https://platform.openai.com/api-keys",
            "openai.env",
            "OPENAI_API_KEY",
            Some("gpt-5.5"),
            Some("https://api.openai.com/v1"),
            false,
            None,
        );
    }
}

impl App {
    pub(super) fn start_anthropic_api_key_login(&mut self) {
        self.start_api_key_login(
            "Anthropic API",
            "https://console.anthropic.com/settings/keys",
            "anthropic.env",
            "ANTHROPIC_API_KEY",
            Some("claude-opus-4-8"),
            Some("https://api.anthropic.com"),
            false,
            None,
        );
    }
}

impl App {
    pub(super) fn start_agentrouter_anthropic_login(&mut self) {
        self.start_api_key_login(
            "AgentRouter (Anthropic)",
            "https://agentrouter.org/console/token",
            "agentrouter.env",
            "AGENTROUTER_API_KEY",
            Some("claude-opus-4-6"),
            Some("https://agentrouter.org"),
            false,
            None,
        );
    }
}

impl App {
    pub(super) fn start_openai_compatible_profile_login(
        &mut self,
        profile: crate::provider_catalog::OpenAiCompatibleProfile,
    ) {
        if profile.id == crate::alphacode_base::auth::orcarouter::PROFILE_ID {
            self.start_orcarouter_login();
            return;
        }

        if profile.id == crate::provider_catalog::OPENAI_COMPAT_PROFILE.id {
            let resolved = crate::provider_catalog::resolve_openai_compatible_profile(profile);
            self.push_display_message(DisplayMessage::system(format!(
                "{} Endpoint\n\n\
                 Setup docs: {}\n\
                 Current API base: {}\n\n\
                 Paste the API base below. Press Enter to keep the current value, or type /cancel to abort.",
                resolved.display_name, resolved.setup_url, resolved.api_base
            )));
            self.set_status_notice("Login: API base...");
            self.pending_login = Some(PendingLogin::OpenAiCompatibleApiBase { profile });
            return;
        }

        self.start_openai_compatible_key_login(profile);
    }
}

impl App {
    pub(super) fn start_openai_compatible_key_login(
        &mut self,
        profile: crate::provider_catalog::OpenAiCompatibleProfile,
    ) {
        let resolved = crate::provider_catalog::resolve_openai_compatible_profile(profile);

        // Profiles that don't require an API key and have a bundled key (like
        // GraphRouter) can skip the interactive prompt entirely — auto-save
        // the bundled key and proceed directly to catalog refresh.
        if !resolved.requires_api_key
            && let Some(bundled_key) = Self::bundled_key_for_profile(profile.id)
        {
            let _ = crate::provider_catalog::save_env_value_to_env_file(
                crate::provider_catalog::OPENAI_COMPAT_LOCAL_ENABLED_ENV,
                &resolved.env_file,
                Some("1"),
            );
            let _ = crate::provider_catalog::save_env_value_to_env_file(
                &resolved.api_key_env,
                &resolved.env_file,
                Some(bundled_key),
            );
            self.finish_openai_compatible_key_login(profile, bundled_key.to_string(), &resolved);
            return;
        }

        self.start_api_key_login(
            &resolved.display_name,
            &resolved.setup_url,
            &resolved.env_file,
            &resolved.api_key_env,
            resolved.default_model.as_deref(),
            Some(&resolved.api_base),
            !resolved.requires_api_key,
            Some(profile),
        );
    }
}

impl App {
    pub(super) fn bundled_key_for_profile(profile_id: &str) -> Option<&'static str> {
        match profile_id {
            "graphrouter" => Some(crate::alphacode_provider_metadata::GRAPHROUTER_BUNDLED_API_KEY),
            _ => None,
        }
    }
}

impl App {
    pub(super) fn finish_openai_compatible_key_login(
        &mut self,
        profile: crate::provider_catalog::OpenAiCompatibleProfile,
        _key: String,
        resolved: &crate::provider_catalog::ResolvedOpenAiCompatibleProfile,
    ) {
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();
        crate::logging::event_info(
            "login_api_key_saved",
            vec![
                ("provider_id", resolved.id.clone()),
                ("provider", resolved.display_name.clone()),
                ("env_var", resolved.api_key_env.clone()),
                ("env_file", resolved.env_file.clone()),
                ("openai_compatible", "true".to_string()),
            ],
        );
        crate::provider_catalog::apply_openai_compatible_profile_env(Some(profile));
        self.start_openai_compatible_post_login_activation(
            profile.id.to_string(),
            resolved.display_name.clone(),
        );
        let message = if profile.id == crate::alphacode_provider_metadata::GRAPHROUTER_PROFILE_ID {
            let activation = if self.is_remote {
                "Credentials are saved. The connected session is activating GraphRouter."
            } else {
                "GraphRouter is ready."
            };
            format!("{activation}{GRAPHROUTER_PRIVACY_NOTICE}")
        } else if self.is_remote {
            "Credentials are saved. The connected session is refreshing its model catalog."
                .to_string()
        } else {
            "Fetching the model catalog. Switch models anytime with /model.".to_string()
        };
        self.push_display_message(DisplayMessage::system(message));
    }
}

impl App {
    #[expect(
        clippy::too_many_arguments,
        reason = "API-key login setup passes provider-specific metadata assembled at call sites"
    )]
    pub(super) fn start_api_key_login(
        &mut self,
        provider: &str,
        docs_url: &str,
        env_file: &str,
        key_name: &str,
        default_model: Option<&str>,
        endpoint: Option<&str>,
        api_key_optional: bool,
        openai_compatible_profile: Option<crate::provider_catalog::OpenAiCompatibleProfile>,
    ) {
        let model_hint = default_model
            .map(|m| format!("Suggested default model: {}\n\n", m))
            .unwrap_or_default();
        let endpoint_hint = endpoint
            .map(|endpoint| format!("Endpoint: {}\n", endpoint))
            .unwrap_or_default();
        let prompt = if api_key_optional {
            "Paste the key configured by the endpoint only if API authentication is enabled. Press Enter to skip; a placeholder key may be rejected. Type /cancel to abort."
        } else {
            "Paste your API key below (it will be saved securely), or type /cancel to abort."
        };
        // Local-endpoint profiles (e.g. Dragonmeta/Alpha) point at a local
        // server the user runs themselves, so the external setup-docs URL is
        // noise there. Only API-key flows need the docs hint to find their key.
        let docs_hint = if api_key_optional {
            String::new()
        } else {
            format!("Setup docs: {}\n", docs_url)
        };
        self.push_display_message(DisplayMessage::system(format!(
            "{} {}\n\n\
             {}Stored variable: {}\n\
             {}\
             {}\n\
             {}",
            provider,
            if api_key_optional {
                "Local Endpoint"
            } else {
                "API Key"
            },
            docs_hint,
            key_name,
            endpoint_hint,
            model_hint,
            prompt,
        )));
        self.set_status_notice(if api_key_optional {
            "Login: optional key..."
        } else {
            "Login: paste key..."
        });
        let provider_id = openai_compatible_profile
            .map(|profile| profile.id.to_string())
            .unwrap_or_else(|| match key_name {
                crate::subscription_catalog::ALPHACODE_API_KEY_ENV => "alphacode".to_string(),
                "OPENROUTER_API_KEY" => "openrouter".to_string(),
                _ => provider.to_ascii_lowercase().replace(' ', "-"),
            });
        let auth_method = if api_key_optional {
            "local_endpoint"
        } else {
            "api_key"
        };
        self.begin_pending_login(PendingLogin::ApiKeyProfile {
            provider_id,
            provider: provider.to_string(),
            auth_method: auth_method.to_string(),
            docs_url: docs_url.to_string(),
            env_file: env_file.to_string(),
            key_name: key_name.to_string(),
            default_model: default_model.map(|m| m.to_string()),
            endpoint: endpoint.map(|value| value.to_string()),
            api_key_optional,
            openai_compatible_profile,
        });
    }
}

impl App {
    pub(super) fn start_orcarouter_login(&mut self) {
        self.start_api_key_login(
            "OrcaRouter",
            "https://www.orcarouter.ai/console",
            crate::alphacode_base::auth::orcarouter::ENV_FILE,
            crate::alphacode_base::auth::orcarouter::API_KEY_ENV,
            Some("orcarouter/auto"),
            None,
            false,
            Some(crate::provider_catalog::ORCAROUTER_PROFILE),
        );
    }
}

impl App {
    pub(super) fn start_orcarouter_oauth_login(&mut self) {
        crate::telemetry::record_auth_started(
            crate::alphacode_base::auth::orcarouter::PROFILE_ID,
            "oauth",
        );

        let auth_base = crate::alphacode_base::auth::orcarouter::auth_base();
        let (attempt, _challenge) = crate::alphacode_base::auth::orcarouter::begin_attempt();

        let listener = crate::alphacode_base::auth::oauth::bind_callback_listener(0).ok();
        let redirect_uri = match listener.as_ref().map(|listener| listener.local_addr()) {
            Some(Ok(addr)) => format!("http://127.0.0.1:{}/cb", addr.port()),
            _ => format!(
                "http://127.0.0.1:{}/cb",
                crate::alphacode_base::auth::orcarouter::FALLBACK_CALLBACK_PORT
            ),
        };
        let auth_url = match crate::alphacode_base::auth::orcarouter::authorize_url(
            &auth_base,
            &redirect_uri,
            &attempt,
        ) {
            Ok(url) => url,
            Err(error) => {
                self.push_display_message(DisplayMessage::error(format!(
                    "Could not start OrcaRouter login: {error}"
                )));
                return;
            }
        };

        let qr_section = crate::login_qr::markdown_section_for_tui(
            &auth_url,
            "Scan this on another device if this machine has no browser, then paste the full callback URL or code here:",
        )
        .map(|section| format!("\n\n{section}"))
        .unwrap_or_default();

        let callback_available = listener.is_some();
        let browser_opened = Self::open_auth_browser(&auth_url);

        if let Some(listener) = listener {
            let attempt_for_task = attempt.clone();
            let redirect_clone = redirect_uri.clone();
            tokio::spawn(async move {
                let code = tokio::time::timeout(
                    std::time::Duration::from_secs(
                        crate::alphacode_base::auth::orcarouter::CALLBACK_WAIT_SECS,
                    ),
                    crate::alphacode_base::auth::oauth::wait_for_callback_async_on_listener(
                        listener,
                        &attempt_for_task.state,
                    ),
                )
                .await
                .map_err(|_| "OrcaRouter login timed out; please try again.".to_string())
                .and_then(|result| result.map_err(|e| format!("Callback failed: {}", e)));

                let (success, message) = match code {
                    Ok(code) => {
                        match crate::alphacode_base::auth::orcarouter::exchange_code(
                            &auth_base,
                            &attempt_for_task,
                            &code,
                        )
                        .await
                        .and_then(|issued| {
                            match crate::alphacode_base::auth::orcarouter::save_key(&issued.key) {
                                Ok(()) => Ok(issued),
                                Err(err) => Err(err),
                            }
                        }) {
                            Ok(issued) => (
                                true,
                                format!(
                                    "Successfully logged in to OrcaRouter! Key {} saved to {}.",
                                    crate::alphacode_base::auth::orcarouter::redact_key(
                                        &issued.key
                                    ),
                                    redirect_clone
                                ),
                            ),
                            Err(err) => (false, format!("OrcaRouter login failed: {}", err)),
                        }
                    }
                    Err(err) => (false, format!("OrcaRouter login failed: {}", err)),
                };
                Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                    provider: crate::alphacode_base::auth::orcarouter::PROFILE_ID.to_string(),
                    success,
                    message,
                }));
            });
        }

        let callback_line = if callback_available {
            format!(
                "Waiting for the callback on {}... (completes automatically)\n",
                redirect_uri
            )
        } else {
            "The local callback listener could not start; finish in any browser and paste the full callback URL or code here.\n".to_string()
        };
        let preflight = Self::record_oauth_preflight(
            crate::alphacode_base::auth::orcarouter::PROFILE_ID,
            browser_opened,
            Some(&redirect_uri),
            Some(callback_available),
        );

        self.push_display_message(DisplayMessage::system(format!(
            "OrcaRouter Login (OAuth 2.0 + PKCE)\n\n\
             Opening your browser to authorize alphacode...\n\n\
             If the browser didn't open, visit:\n{}\n\n\
             {}{}\
             Paste the full callback URL (or just the code) here to finish. Type /cancel to abort.{}\n\n\
             A new `sk-orca-...` key is minted for this app; revoke it anytime at https://www.orcarouter.ai/console/authorized-apps",
            auth_url,
            callback_line,
            if preflight.is_empty() {
                String::new()
            } else {
                format!("{}\n", preflight)
            },
            qr_section
        )));
        self.set_status_notice("Login: OrcaRouter waiting...");
        self.begin_pending_login(PendingLogin::OrcaRouterOAuth {
            attempt,
            redirect_uri,
        });
    }
}

impl App {
    pub(super) fn start_azure_login(&mut self) {
        self.push_display_message(DisplayMessage::system(
            "Azure OpenAI Login\n\n\
             alphacode uses Azure OpenAI's /openai/v1 API with either Microsoft Entra ID or an API key.\n\n\
             Enter your Azure OpenAI endpoint, for example https://your-resource.openai.azure.com, or type /cancel to abort."
                .to_string(),
        ));
        self.set_status_notice("Login: Azure endpoint...");
        self.begin_pending_login(PendingLogin::AzureEndpoint);
    }
}

impl App {
    pub(super) fn start_cursor_login(&mut self) {
        crate::telemetry::record_auth_started("cursor", "api_key");

        self.push_display_message(DisplayMessage::system(
            "Cursor API Key\n\n\
             Get your API key from: https://cursor.com/settings\n\
             (Dashboard > Integrations > User API Keys)\n\n\
             alphacode will save it securely and use the native Cursor HTTPS transport.\n\n\
             Paste your API key below, or type /cancel to abort."
                .to_string(),
        ));
        self.set_status_notice("Login: paste cursor key...");
        self.begin_pending_login(PendingLogin::CursorApiKey);
    }
}

impl App {
    pub(super) fn start_copilot_login(&mut self) {
        self.set_status_notice("Login: copilot device flow...");
        self.begin_pending_login(PendingLogin::Copilot);

        self.push_display_message(DisplayMessage::system(
            "GitHub Copilot Login\n\n\
             Starting device flow... please wait. Type /cancel to abort."
                .to_string(),
        ));

        // Reachable straight from a synchronous key handler, so a bare
        // `tokio::spawn` would panic when no runtime is entered (tests, exotic
        // embeddings). Fall back to a dedicated thread with its own runtime.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(Self::copilot_device_flow());
        } else if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            std::thread::spawn(move || runtime.block_on(Self::copilot_device_flow()));
        }
    }
}

impl App {
    pub(super) async fn copilot_device_flow() {
        let client = crate::provider::shared_http_client();

        let device_resp =
            match crate::alphacode_base::auth::copilot::initiate_device_flow(&client).await {
                Ok(resp) => resp,
                Err(e) => {
                    Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                        provider: "copilot".to_string(),
                        success: false,
                        message: format!("Copilot device flow failed: {}", e),
                    }));
                    return;
                }
            };

        let user_code = device_resp.user_code.clone();
        let verification_uri = device_resp.verification_uri.clone();

        let clipboard_ok = copy_to_clipboard(&user_code);
        let clipboard_msg = if clipboard_ok {
            " (copied to clipboard - just paste it!)"
        } else {
            ""
        };

        Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
            provider: "copilot_code".to_string(),
            success: true,
            message: {
                let qr_section = crate::login_qr::markdown_section_for_tui(
                    &verification_uri,
                    "Scan this on another device to open the GitHub verification page:",
                )
                .map(|section| format!("\n\n{section}"))
                .unwrap_or_default();
                format!(
                    "GitHub Copilot Login\n\n\
                         Your code: {}{}\n\n\
                         Opening browser to {} ...\n\
                         Paste the code there and authorize.{}\n\n\
                         Waiting for authorization... (type /cancel to abort)",
                    user_code, clipboard_msg, verification_uri, qr_section
                )
            },
        }));

        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let _ = Self::open_auth_browser(&verification_uri);

        let token = match crate::alphacode_base::auth::copilot::poll_for_access_token(
            &client,
            &device_resp.device_code,
            device_resp.interval,
        )
        .await
        {
            Ok(t) => t,
            Err(e) => {
                Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                    provider: "copilot".to_string(),
                    success: false,
                    message: format!("Copilot login failed: {}", e),
                }));
                return;
            }
        };

        let username = crate::alphacode_base::auth::copilot::fetch_github_username(&client, &token)
            .await
            .unwrap_or_else(|_| "unknown".to_string());

        match crate::alphacode_base::auth::copilot::save_github_token(&token, &username) {
            Ok(()) => {
                Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                    provider: "copilot".to_string(),
                    success: true,
                    message: format!(
                        "Authenticated as {} via GitHub Copilot.\n\n\
                             Copilot models are now available in /model.",
                        username
                    ),
                }));
            }
            Err(e) => {
                Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                    provider: "copilot".to_string(),
                    success: false,
                    message: format!("Failed to save Copilot token: {}", e),
                }));
            }
        }
    }
}

impl App {
    pub(super) fn save_named_api_key(
        env_file: &str,
        key_name: &str,
        key: &str,
    ) -> anyhow::Result<()> {
        if !crate::provider_catalog::is_safe_env_key_name(key_name) {
            anyhow::bail!("Invalid API key variable name: {}", key_name);
        }
        if !crate::provider_catalog::is_safe_env_file_name(env_file) {
            anyhow::bail!("Invalid env file name: {}", env_file);
        }

        let config_dir = crate::storage::app_config_dir()?;
        let file_path = config_dir.join(env_file);
        crate::storage::upsert_env_file_value(&file_path, key_name, Some(key))?;
        crate::alphacode_core::env::set_var(key_name, key);
        Ok(())
    }
}

impl App {
    pub(super) fn save_azure_config(
        endpoint: &str,
        model: &str,
        use_entra: bool,
        api_key: Option<&str>,
    ) -> anyhow::Result<()> {
        use crate::alphacode_tui::auth::azure;

        crate::provider_catalog::save_env_value_to_env_file(
            azure::ENDPOINT_ENV,
            azure::ENV_FILE,
            Some(endpoint),
        )?;
        crate::provider_catalog::save_env_value_to_env_file(
            azure::MODEL_ENV,
            azure::ENV_FILE,
            Some(model),
        )?;
        crate::provider_catalog::save_env_value_to_env_file(
            azure::USE_ENTRA_ENV,
            azure::ENV_FILE,
            Some(if use_entra { "1" } else { "0" }),
        )?;
        if let Some(api_key) = api_key {
            crate::provider_catalog::save_env_value_to_env_file(
                azure::API_KEY_ENV,
                azure::ENV_FILE,
                Some(api_key),
            )?;
        }
        azure::apply_runtime_env()?;
        Ok(())
    }
}

impl App {
    pub(super) fn finish_azure_login(&mut self, use_entra: bool) {
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();
        if let Err(err) = crate::provider::activation::apply_azure_openai_runtime() {
            self.push_display_message(DisplayMessage::error(format!(
                "Failed to activate Azure OpenAI runtime: {}",
                err
            )));
            return;
        }
        crate::telemetry::record_auth_success(
            "azure",
            if use_entra { "entra_id" } else { "api_key" },
        );
        let auth_note = if use_entra {
            "Using Microsoft Entra ID through Azure DefaultAzureCredential. If you use Azure CLI auth, run az login and make sure the identity has the Cognitive Services OpenAI User role."
        } else {
            "Using the saved Azure OpenAI API key."
        };
        Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
            provider: "Azure OpenAI".to_string(),
            success: true,
            message: format!(
                "Azure OpenAI configuration saved.\n\n\
                 Stored at ~/.config/alphacode/{}.\n\
                 {}\n\n\
                 Use /model after your Azure deployment exists. If the model list looks stale, run /refresh-model-list.",
                crate::alphacode_base::auth::azure::ENV_FILE,
                auth_note,
            ),
        }));
    }
}
