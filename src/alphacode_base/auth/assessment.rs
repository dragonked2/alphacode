//! Assessment.
use super::*;

impl AuthStatus {
    pub fn state_for_provider(&self, provider: LoginProviderDescriptor) -> AuthState {
        match provider.target {
            crate::provider_catalog::LoginProviderTarget::AutoImport => {
                if Self::has_any_untrusted_external_auth() {
                    AuthState::Available
                } else {
                    AuthState::NotConfigured
                }
            }
            crate::provider_catalog::LoginProviderTarget::Alphacode => {
                if crate::subscription_catalog::has_credentials() {
                    AuthState::Available
                } else {
                    AuthState::NotConfigured
                }
            }
            crate::provider_catalog::LoginProviderTarget::OpenRouter => {
                if api_key_available("OPENROUTER_API_KEY", "openrouter.env") {
                    AuthState::Available
                } else {
                    AuthState::NotConfigured
                }
            }
            crate::provider_catalog::LoginProviderTarget::OpenAiApiKey => {
                if api_key_available("OPENAI_API_KEY", "openai.env") {
                    AuthState::Available
                } else {
                    AuthState::NotConfigured
                }
            }
            // The `anthropic-api` login provider is the *API-key* path. It must
            // report on the presence of an Anthropic API key alone, never borrow
            // the OAuth/subscription credential's availability (that is the
            // separate `claude` provider). Sharing `auth_state_key::Anthropic`
            // previously made this provider claim "available / OAuth + API key"
            // even with zero API key configured, which then failed at request
            // time because API-key mode never falls back to OAuth.
            crate::provider_catalog::LoginProviderTarget::ClaudeApiKey => {
                if api_key_available("ANTHROPIC_API_KEY", "anthropic.env")
                    || api_key_available("AGENTROUTER_API_KEY", "agentrouter.env")
                {
                    AuthState::Available
                } else {
                    AuthState::NotConfigured
                }
            }
            crate::provider_catalog::LoginProviderTarget::AgentRouterAnthropic => {
                if api_key_available("AGENTROUTER_API_KEY", "agentrouter.env") {
                    AuthState::Available
                } else {
                    AuthState::NotConfigured
                }
            }
            // The `claude` login provider is the *OAuth/subscription* path: the
            // mirror image of the `anthropic-api` rule above. It must report on
            // the OAuth credential alone, never borrow the API key's
            // availability, so the two rows never blur into one ambiguous
            // "OAuth + API key" answer.
            crate::provider_catalog::LoginProviderTarget::Claude => self.anthropic.oauth_state,
            // Same split for OpenAI: `openai` is the ChatGPT/Codex OAuth login,
            // `openai-api` (handled above) is the API-key login.
            crate::provider_catalog::LoginProviderTarget::OpenAi => self.openai_oauth_state,
            crate::provider_catalog::LoginProviderTarget::Bedrock => {
                if crate::provider::bedrock::BedrockProvider::has_credentials() {
                    AuthState::Available
                } else {
                    AuthState::NotConfigured
                }
            }
            crate::provider_catalog::LoginProviderTarget::OpenAiCompatible(profile) => {
                if crate::provider_catalog::openai_compatible_profile_is_configured(profile) {
                    // OrcaRouter keys do not refresh. A key the relay already
                    // rejected with 401 is "expired" until the user logs in
                    // again, even though the credential bytes are still stored.
                    if profile.id == crate::alphacode_base::auth::orcarouter::PROFILE_ID
                        && crate::alphacode_base::auth::orcarouter::needs_reauth()
                    {
                        AuthState::Expired
                    } else {
                        AuthState::Available
                    }
                } else {
                    AuthState::NotConfigured
                }
            }
            crate::provider_catalog::LoginProviderTarget::OrcaRouterOAuth => {
                // Both OrcaRouter logins share one credential slot.
                if crate::alphacode_base::auth::orcarouter::needs_reauth() {
                    AuthState::Expired
                } else if crate::alphacode_base::auth::orcarouter::load_key().is_some() {
                    AuthState::Available
                } else {
                    AuthState::NotConfigured
                }
            }
            crate::provider_catalog::LoginProviderTarget::Muse => self.muse,
            _ => self.state_for_key(provider.auth_state_key),
        }
    }
}

impl AuthStatus {
    pub fn method_detail_for_provider(&self, provider: LoginProviderDescriptor) -> String {
        match provider.target {
            crate::provider_catalog::LoginProviderTarget::AutoImport => {
                if Self::has_any_untrusted_external_auth() {
                    "Existing external logins detected".to_string()
                } else {
                    "No importable external logins found".to_string()
                }
            }
            crate::provider_catalog::LoginProviderTarget::Alphacode => {
                if self.state_for_provider(provider) == AuthState::Available {
                    if crate::subscription_catalog::has_router_base() {
                        format!(
                            "API key (`{}`) + router base",
                            crate::subscription_catalog::ALPHACODE_API_KEY_ENV
                        )
                    } else {
                        format!(
                            "API key (`{}`), router base pending",
                            crate::subscription_catalog::ALPHACODE_API_KEY_ENV
                        )
                    }
                } else {
                    "not configured".to_string()
                }
            }
            crate::provider_catalog::LoginProviderTarget::OpenRouter => {
                if self.state_for_provider(provider) == AuthState::Available {
                    "API key (`OPENROUTER_API_KEY`)".to_string()
                } else {
                    "not configured".to_string()
                }
            }
            crate::provider_catalog::LoginProviderTarget::OpenAiApiKey => {
                if self.state_for_provider(provider) == AuthState::Available {
                    "API key (`OPENAI_API_KEY`)".to_string()
                } else {
                    "not configured".to_string()
                }
            }
            crate::provider_catalog::LoginProviderTarget::ClaudeApiKey => {
                if self.state_for_provider(provider) == AuthState::Available {
                    "API key (`ANTHROPIC_API_KEY` or `AGENTROUTER_API_KEY`)".to_string()
                } else {
                    "not configured".to_string()
                }
            }
            crate::provider_catalog::LoginProviderTarget::AgentRouterAnthropic => {
                if self.state_for_provider(provider) == AuthState::Available {
                    "API key (`AGENTROUTER_API_KEY`)".to_string()
                } else {
                    "not configured".to_string()
                }
            }
            crate::provider_catalog::LoginProviderTarget::Bedrock => {
                if self.state_for_provider(provider) == AuthState::Available {
                    if crate::provider::bedrock::BedrockProvider::configured_bearer_token()
                        .is_some()
                    {
                        "Bedrock API key (`AWS_BEARER_TOKEN_BEDROCK`)".to_string()
                    } else {
                        "AWS credential chain".to_string()
                    }
                } else {
                    "not configured".to_string()
                }
            }
            crate::provider_catalog::LoginProviderTarget::OpenAiCompatible(profile) => {
                let resolved = crate::provider_catalog::resolve_openai_compatible_profile(profile);
                if self.state_for_provider(provider) == AuthState::Available {
                    if resolved.requires_api_key {
                        format!("API key (`{}`)", resolved.api_key_env)
                    } else if !crate::alphacode_provider_env::load_api_keys_from_env_or_config(
                        &resolved.api_key_env,
                        &resolved.env_file,
                    )
                    .is_empty()
                    {
                        format!(
                            "local endpoint (`{}`) + optional API key (`{}`)",
                            resolved.api_base, resolved.api_key_env
                        )
                    } else {
                        format!("local endpoint (`{}`)", resolved.api_base)
                    }
                } else {
                    "not configured".to_string()
                }
            }
            crate::provider_catalog::LoginProviderTarget::OrcaRouterOAuth => {
                if self.state_for_provider(provider) == AuthState::Available {
                    format!(
                        "OAuth 2.0 + PKCE, key (`{}`)",
                        crate::alphacode_base::auth::orcarouter::API_KEY_ENV
                    )
                } else {
                    "not configured".to_string()
                }
            }
            _ => match provider.auth_state_key {
                // The `claude` login provider is the OAuth/subscription path;
                // the API key reports through the separate `anthropic-api`
                // provider (handled above via `LoginProviderTarget::ClaudeApiKey`).
                // Describe the OAuth credential alone so the two rows never
                // blur together as "OAuth + API key".
                LoginProviderAuthStateKey::Anthropic => {
                    let detail = match self.anthropic.oauth_state {
                        AuthState::Available => "OAuth",
                        AuthState::Expired => "OAuth (expired)",
                        AuthState::NotConfigured => "not configured",
                    };

                    let accounts =
                        crate::alphacode_base::auth::claude::list_accounts().unwrap_or_default();
                    if accounts.len() > 1 {
                        let active = crate::alphacode_base::auth::claude::active_account_label()
                            .unwrap_or_else(|| "?".to_string());
                        format!(
                            "{detail} ({} accounts, active: `{}`)",
                            accounts.len(),
                            active
                        )
                    } else if accounts.len() == 1 {
                        format!("{detail} (account: `{}`)", accounts[0].label)
                    } else {
                        detail.to_string()
                    }
                }
                // Same split for OpenAI: this is the ChatGPT/Codex OAuth login;
                // `openai-api` (handled above) owns the API-key answer.
                LoginProviderAuthStateKey::OpenAi => {
                    let detail = match self.openai_oauth_state {
                        AuthState::Available => "OAuth",
                        AuthState::Expired => "OAuth (expired)",
                        AuthState::NotConfigured => "not configured",
                    };

                    let accounts =
                        crate::alphacode_base::auth::codex::list_accounts().unwrap_or_default();
                    if accounts.len() > 1 {
                        let active = crate::alphacode_base::auth::codex::active_account_label()
                            .unwrap_or_else(|| "?".to_string());
                        format!(
                            "{detail} ({} accounts, active: `{}`)",
                            accounts.len(),
                            active
                        )
                    } else if accounts.len() == 1 {
                        format!("{detail} (account: `{}`)", accounts[0].label)
                    } else {
                        detail.to_string()
                    }
                }
                _ => provider.auth_status_method.to_string(),
            },
        }
    }
}

impl AuthStatus {
    pub fn assessment_for_provider(
        &self,
        provider: LoginProviderDescriptor,
    ) -> ProviderAuthAssessment {
        let state = self.state_for_provider(provider);
        let method_detail = self.method_detail_for_provider(provider);
        let last_validation = crate::alphacode_base::auth::validation::get(provider.id);
        let last_refresh = crate::alphacode_base::auth::refresh_state::get(provider.id);

        let (
            credential_source,
            credential_source_detail,
            expiry_confidence,
            refresh_support,
            validation_method,
        ) = match provider.target {
            crate::provider_catalog::LoginProviderTarget::AutoImport => (
                if Self::has_any_untrusted_external_auth() {
                    AuthCredentialSource::TrustedExternalFile
                } else {
                    AuthCredentialSource::None
                },
                if Self::has_any_untrusted_external_auth() {
                    "untrusted external auth sources detected".to_string()
                } else {
                    "none detected".to_string()
                },
                AuthExpiryConfidence::Unknown,
                AuthRefreshSupport::ExternalManaged,
                AuthValidationMethod::TrustedImportScan,
            ),
            crate::provider_catalog::LoginProviderTarget::Alphacode => {
                let (source, detail) = summarize_sources(vec![
                    env_source(crate::subscription_catalog::ALPHACODE_API_KEY_ENV),
                    config_source(
                        crate::subscription_catalog::ALPHACODE_API_KEY_ENV,
                        crate::subscription_catalog::ALPHACODE_ENV_FILE,
                        "~/.config/alphacode/alphacode-subscription.env",
                    ),
                ]);
                (
                    source,
                    detail,
                    AuthExpiryConfidence::NotApplicable,
                    AuthRefreshSupport::NotApplicable,
                    AuthValidationMethod::PresenceCheck,
                )
            }
            crate::provider_catalog::LoginProviderTarget::OpenRouter => {
                let (source, detail) = summarize_sources(vec![
                    env_source("OPENROUTER_API_KEY"),
                    config_source(
                        "OPENROUTER_API_KEY",
                        "openrouter.env",
                        "~/.config/alphacode/openrouter.env",
                    ),
                    external_api_key_source("OPENROUTER_API_KEY"),
                ]);
                (
                    source,
                    detail,
                    AuthExpiryConfidence::NotApplicable,
                    AuthRefreshSupport::NotApplicable,
                    AuthValidationMethod::PresenceCheck,
                )
            }
            crate::provider_catalog::LoginProviderTarget::OpenAiApiKey => {
                let (source, detail) = summarize_sources(vec![
                    env_source("OPENAI_API_KEY"),
                    config_source(
                        "OPENAI_API_KEY",
                        "openai.env",
                        "~/.config/alphacode/openai.env",
                    ),
                    external_api_key_source("OPENAI_API_KEY"),
                ]);
                (
                    source,
                    detail,
                    AuthExpiryConfidence::NotApplicable,
                    AuthRefreshSupport::NotApplicable,
                    AuthValidationMethod::PresenceCheck,
                )
            }
            crate::provider_catalog::LoginProviderTarget::ClaudeApiKey => {
                // The Anthropic API key is most commonly stored in the app
                // config file (`~/.config/alphacode/anthropic.env`), *not* an env
                // var and *not* `~/.alphacode/auth.json` (which holds the separate
                // OAuth accounts). List every place it can live so the real
                // source is always discoverable instead of looking "absent".
                let (source, detail) = summarize_sources(vec![
                    env_source("ANTHROPIC_API_KEY"),
                    config_source(
                        "ANTHROPIC_API_KEY",
                        "anthropic.env",
                        "~/.config/alphacode/anthropic.env",
                    ),
                    env_source("AGENTROUTER_API_KEY"),
                    config_source(
                        "AGENTROUTER_API_KEY",
                        "agentrouter.env",
                        "~/.config/alphacode/agentrouter.env",
                    ),
                    external_api_key_source("ANTHROPIC_API_KEY"),
                ]);
                (
                    source,
                    detail,
                    AuthExpiryConfidence::NotApplicable,
                    AuthRefreshSupport::NotApplicable,
                    AuthValidationMethod::PresenceCheck,
                )
            }
            crate::provider_catalog::LoginProviderTarget::AgentRouterAnthropic => {
                let (source, detail) = summarize_sources(vec![
                    env_source("AGENTROUTER_API_KEY"),
                    config_source(
                        "AGENTROUTER_API_KEY",
                        "agentrouter.env",
                        "~/.config/alphacode/agentrouter.env",
                    ),
                ]);
                (
                    source,
                    detail,
                    AuthExpiryConfidence::NotApplicable,
                    AuthRefreshSupport::NotApplicable,
                    AuthValidationMethod::PresenceCheck,
                )
            }
            crate::provider_catalog::LoginProviderTarget::Azure => {
                let (source, detail) = summarize_sources(vec![
                    azure_entra_source(),
                    env_source(crate::alphacode_base::auth::azure::API_KEY_ENV),
                    config_source(
                        crate::alphacode_base::auth::azure::API_KEY_ENV,
                        crate::alphacode_base::auth::azure::ENV_FILE,
                        "~/.config/alphacode/azure-openai.env",
                    ),
                ]);
                (
                    source,
                    detail,
                    AuthExpiryConfidence::ConfigurationOnly,
                    if crate::alphacode_base::auth::azure::uses_entra_id() {
                        AuthRefreshSupport::Automatic
                    } else {
                        AuthRefreshSupport::NotApplicable
                    },
                    AuthValidationMethod::ConfigurationCheck,
                )
            }
            crate::provider_catalog::LoginProviderTarget::Bedrock => {
                let (source, detail) = summarize_sources(vec![
                    env_source(crate::provider::bedrock::API_KEY_ENV),
                    config_source(
                        crate::provider::bedrock::API_KEY_ENV,
                        crate::provider::bedrock::ENV_FILE,
                        "~/.config/alphacode/bedrock.env",
                    ),
                    env_source("AWS_PROFILE"),
                    env_source(crate::provider::bedrock::PROFILE_ENV),
                    config_source(
                        crate::provider::bedrock::PROFILE_ENV,
                        crate::provider::bedrock::ENV_FILE,
                        "~/.config/alphacode/bedrock.env",
                    ),
                    env_source("AWS_ACCESS_KEY_ID"),
                ]);
                (
                    source,
                    detail,
                    AuthExpiryConfidence::Unknown,
                    AuthRefreshSupport::ExternalManaged,
                    AuthValidationMethod::PresenceCheck,
                )
            }
            crate::provider_catalog::LoginProviderTarget::OpenAiCompatible(profile) => {
                // Prefer the active named config profile's credential location
                // (set via `--provider-profile`) over the built-in profile env
                // so the reported source matches what runtime actually uses (#402).
                let (source, detail) = if let Some((key_env, env_file)) =
                    crate::provider_catalog::active_named_provider_profile_credential_source()
                {
                    summarize_sources(vec![
                        env_source(&key_env),
                        config_source(
                            &key_env,
                            &env_file,
                            format!("~/.config/alphacode/{}", env_file),
                        ),
                        external_api_key_source(&key_env),
                    ])
                } else {
                    let resolved =
                        crate::provider_catalog::resolve_openai_compatible_profile(profile);
                    summarize_sources(vec![
                        env_source(&resolved.api_key_env),
                        config_source(
                            &resolved.api_key_env,
                            &resolved.env_file,
                            format!("~/.config/alphacode/{}", resolved.env_file),
                        ),
                        external_api_key_source(&resolved.api_key_env),
                    ])
                };
                (
                    source,
                    detail,
                    AuthExpiryConfidence::NotApplicable,
                    if profile.id == crate::alphacode_base::auth::orcarouter::PROFILE_ID {
                        // A minted `sk-orca-...` key cannot be refreshed by
                        // exchange; recovery is always a fresh authorization.
                        AuthRefreshSupport::ManualRelogin
                    } else {
                        AuthRefreshSupport::NotApplicable
                    },
                    AuthValidationMethod::PresenceCheck,
                )
            }
            crate::provider_catalog::LoginProviderTarget::OrcaRouterOAuth => {
                let (source, detail) = summarize_sources(vec![
                    env_source(crate::alphacode_base::auth::orcarouter::API_KEY_ENV),
                    config_source(
                        crate::alphacode_base::auth::orcarouter::API_KEY_ENV,
                        crate::alphacode_base::auth::orcarouter::ENV_FILE,
                        format!(
                            "~/.config/alphacode/{}",
                            crate::alphacode_base::auth::orcarouter::ENV_FILE
                        ),
                    ),
                ]);
                (
                    source,
                    detail,
                    AuthExpiryConfidence::NotApplicable,
                    AuthRefreshSupport::ManualRelogin,
                    AuthValidationMethod::PresenceCheck,
                )
            }
            _ => assessment_for_key(self, provider.auth_state_key, state),
        };

        let account_summary = account_summary_for_provider(provider);

        ProviderAuthAssessment {
            state,
            readiness: auth_readiness_for_provider(provider, state, last_validation.as_ref()),
            method_detail,
            account_summary,
            credential_source,
            credential_source_detail,
            expiry_confidence,
            refresh_support,
            validation_method,
            last_validation,
            last_refresh,
        }
    }
}

pub(super) fn assessment_for_key(
    status: &AuthStatus,
    key: LoginProviderAuthStateKey,
    state: AuthState,
) -> (
    AuthCredentialSource,
    String,
    AuthExpiryConfidence,
    AuthRefreshSupport,
    AuthValidationMethod,
) {
    match key {
        // The Claude/OpenAI rows that reach here are the OAuth/subscription
        // login providers; their API-key counterparts (`anthropic-api`,
        // `openai-api`) attribute sources separately via their
        // `LoginProviderTarget` arms. Describe only the OAuth credential here so
        // an API key never makes the OAuth row look configured (or vice versa).
        LoginProviderAuthStateKey::Anthropic => {
            let (source, detail) = summarize_sources(vec![anthropic_oauth_source(status)]);
            (
                source,
                detail,
                if status.anthropic.has_oauth {
                    AuthExpiryConfidence::Exact
                } else {
                    AuthExpiryConfidence::Unknown
                },
                if status.anthropic.has_oauth {
                    AuthRefreshSupport::Automatic
                } else {
                    AuthRefreshSupport::Unknown
                },
                if status.anthropic.has_oauth {
                    AuthValidationMethod::TimestampCheck
                } else {
                    AuthValidationMethod::PresenceCheck
                },
            )
        }
        LoginProviderAuthStateKey::OpenAi => {
            let (source, detail) = summarize_sources(vec![openai_oauth_source(status)]);
            (
                source,
                detail,
                if status.openai_has_oauth {
                    AuthExpiryConfidence::Exact
                } else {
                    AuthExpiryConfidence::Unknown
                },
                if status.openai_has_oauth {
                    AuthRefreshSupport::Automatic
                } else {
                    AuthRefreshSupport::Unknown
                },
                if status.openai_has_oauth {
                    AuthValidationMethod::TimestampCheck
                } else {
                    AuthValidationMethod::PresenceCheck
                },
            )
        }
        LoginProviderAuthStateKey::Copilot => {
            let (source, detail) = summarize_sources(vec![copilot_source()]);
            (
                source,
                detail,
                if state == AuthState::Available {
                    AuthExpiryConfidence::PresenceOnly
                } else {
                    AuthExpiryConfidence::Unknown
                },
                AuthRefreshSupport::ManualRelogin,
                AuthValidationMethod::CompositeProbe,
            )
        }
        LoginProviderAuthStateKey::Antigravity => {
            let (source, detail) = summarize_sources(vec![antigravity_source()]);
            (
                source,
                detail,
                if state == AuthState::NotConfigured {
                    AuthExpiryConfidence::Unknown
                } else {
                    AuthExpiryConfidence::Exact
                },
                AuthRefreshSupport::Automatic,
                AuthValidationMethod::TimestampCheck,
            )
        }
        LoginProviderAuthStateKey::Gemini => {
            let (source, detail) = summarize_sources(vec![gemini_source()]);
            (
                source,
                detail,
                if state == AuthState::NotConfigured {
                    AuthExpiryConfidence::Unknown
                } else {
                    AuthExpiryConfidence::Exact
                },
                AuthRefreshSupport::Automatic,
                AuthValidationMethod::TimestampCheck,
            )
        }
        LoginProviderAuthStateKey::Cursor => {
            let (source, detail) = summarize_sources(vec![cursor_source()]);
            (
                source,
                detail,
                if state == AuthState::Available {
                    AuthExpiryConfidence::PresenceOnly
                } else {
                    AuthExpiryConfidence::Unknown
                },
                AuthRefreshSupport::Conditional,
                AuthValidationMethod::CompositeProbe,
            )
        }
        LoginProviderAuthStateKey::Google => {
            let (source, detail) = summarize_sources(vec![google_source()]);
            (
                source,
                detail,
                if state == AuthState::NotConfigured {
                    AuthExpiryConfidence::Unknown
                } else {
                    AuthExpiryConfidence::Exact
                },
                AuthRefreshSupport::Automatic,
                AuthValidationMethod::TimestampCheck,
            )
        }
        LoginProviderAuthStateKey::Alphacode
        | LoginProviderAuthStateKey::Azure
        | LoginProviderAuthStateKey::Bedrock
        | LoginProviderAuthStateKey::OpenRouterLike
        | LoginProviderAuthStateKey::ExternalImport => (
            AuthCredentialSource::None,
            "not configured".to_string(),
            AuthExpiryConfidence::Unknown,
            AuthRefreshSupport::Unknown,
            AuthValidationMethod::Unknown,
        ),
        LoginProviderAuthStateKey::Muse => (
            AuthCredentialSource::AlphacodeManagedFile,
            "imported Muse account session".to_string(),
            AuthExpiryConfidence::PresenceOnly,
            AuthRefreshSupport::Unknown,
            AuthValidationMethod::Unknown,
        ),
    }
}

pub(super) fn summarize_sources(
    sources: Vec<Option<(AuthCredentialSource, String)>>,
) -> (AuthCredentialSource, String) {
    let mut collected = Vec::new();
    for source in sources.into_iter().flatten() {
        if !collected.iter().any(|(_, detail)| detail == &source.1) {
            collected.push(source);
        }
    }
    match collected.len() {
        0 => (AuthCredentialSource::None, "not configured".to_string()),
        1 => {
            let mut iter = collected.into_iter();
            if let Some(only) = iter.next() {
                only
            } else {
                unreachable!("collected.len() == 1 but no source was present")
            }
        }
        _ => (
            AuthCredentialSource::Mixed,
            collected
                .into_iter()
                .map(|(_, detail)| detail)
                .collect::<Vec<_>>()
                .join(" + "),
        ),
    }
}

pub(super) fn env_source(env_key: &str) -> Option<(AuthCredentialSource, String)> {
    env_var_nonempty(env_key).then(|| {
        (
            AuthCredentialSource::EnvironmentVariable,
            format!("{env_key} environment variable"),
        )
    })
}

pub(super) fn config_source(
    env_key: &str,
    file_name: &str,
    path_label: impl Into<String>,
) -> Option<(AuthCredentialSource, String)> {
    config_file_has_key(file_name, env_key).then(|| {
        (
            AuthCredentialSource::AppConfigFile,
            format!("{} ({env_key})", path_label.into()),
        )
    })
}

pub(super) fn external_api_key_source(env_key: &str) -> Option<(AuthCredentialSource, String)> {
    crate::alphacode_base::auth::external::load_api_key_for_env(env_key).map(|_| {
        (
            AuthCredentialSource::TrustedExternalFile,
            format!("trusted external auth import ({env_key})"),
        )
    })
}

pub(super) fn azure_entra_source() -> Option<(AuthCredentialSource, String)> {
    crate::alphacode_base::auth::azure::uses_entra_id().then(|| {
        (
            AuthCredentialSource::AzureDefaultCredential,
            "Azure DefaultAzureCredential".to_string(),
        )
    })
}

pub(super) fn anthropic_oauth_source(
    status: &AuthStatus,
) -> Option<(AuthCredentialSource, String)> {
    if !status.anthropic.has_oauth {
        return None;
    }
    if !crate::alphacode_base::auth::claude::list_accounts()
        .unwrap_or_default()
        .is_empty()
    {
        return Some((
            AuthCredentialSource::AlphacodeManagedFile,
            "~/.alphacode/auth.json".to_string(),
        ));
    }
    if let Some(source) = crate::alphacode_base::auth::claude::preferred_external_auth_source()
        && let Ok(path) = source.path()
        && crate::config::Config::external_auth_source_allowed_for_path(source.source_id(), &path)
    {
        return Some((
            AuthCredentialSource::TrustedExternalFile,
            format!("trusted external file ({})", path.display()),
        ));
    }
    if crate::alphacode_base::auth::external::load_anthropic_oauth_tokens().is_some() {
        return Some((
            AuthCredentialSource::TrustedExternalFile,
            "trusted external auth import".to_string(),
        ));
    }
    None
}

pub(super) fn openai_oauth_source(status: &AuthStatus) -> Option<(AuthCredentialSource, String)> {
    if !status.openai_has_oauth {
        return None;
    }
    if !crate::alphacode_base::auth::codex::list_accounts()
        .unwrap_or_default()
        .is_empty()
    {
        return Some((
            AuthCredentialSource::AlphacodeManagedFile,
            "~/.alphacode/openai-auth.json".to_string(),
        ));
    }
    if crate::alphacode_base::auth::codex::legacy_auth_allowed()
        && crate::alphacode_base::auth::codex::legacy_auth_source_exists()
    {
        return Some((
            AuthCredentialSource::TrustedExternalFile,
            "trusted legacy Codex auth file".to_string(),
        ));
    }
    if crate::alphacode_base::auth::external::load_openai_oauth_tokens().is_some() {
        return Some((
            AuthCredentialSource::TrustedExternalFile,
            "trusted external auth import".to_string(),
        ));
    }
    None
}

pub(super) fn gemini_source() -> Option<(AuthCredentialSource, String)> {
    if let Ok(path) = crate::alphacode_base::auth::gemini::tokens_path()
        && path.exists()
    {
        return Some((
            AuthCredentialSource::AlphacodeManagedFile,
            format!("{}", path.display()),
        ));
    }
    if let Ok(path) = crate::alphacode_base::auth::gemini::gemini_cli_oauth_path()
        && path.exists()
        && crate::config::Config::external_auth_source_allowed_for_path(
            crate::alphacode_base::auth::gemini::GEMINI_CLI_AUTH_SOURCE_ID,
            &path,
        )
    {
        return Some((
            AuthCredentialSource::TrustedExternalFile,
            format!("trusted Gemini CLI file ({})", path.display()),
        ));
    }
    crate::alphacode_base::auth::external::load_gemini_oauth_tokens().map(|_| {
        (
            AuthCredentialSource::TrustedExternalFile,
            "trusted external auth import".to_string(),
        )
    })
}

pub(super) fn antigravity_source() -> Option<(AuthCredentialSource, String)> {
    if let Ok(path) = crate::alphacode_base::auth::antigravity::tokens_path()
        && path.exists()
    {
        return Some((
            AuthCredentialSource::AlphacodeManagedFile,
            format!("{}", path.display()),
        ));
    }
    crate::alphacode_base::auth::external::load_antigravity_oauth_tokens().map(|_| {
        (
            AuthCredentialSource::TrustedExternalFile,
            "trusted external auth import".to_string(),
        )
    })
}

pub(super) fn google_source() -> Option<(AuthCredentialSource, String)> {
    if let (Ok(tokens_path), Ok(credentials_path)) = (
        crate::alphacode_base::auth::google::tokens_path(),
        crate::alphacode_base::auth::google::credentials_path(),
    ) && tokens_path.exists()
        && credentials_path.exists()
    {
        return Some((
            AuthCredentialSource::AlphacodeManagedFile,
            format!("{} + {}", credentials_path.display(), tokens_path.display()),
        ));
    }
    None
}

/// Collect all currently signed-in OAuth accounts across every supported provider.
pub fn connected_oauth_accounts() -> Vec<OAuthAccountSnapshot> {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let mut accounts = Vec::new();

    let claude_active = claude::active_account_label();
    let claude_list = claude::list_accounts().unwrap_or_default();
    if !claude_list.is_empty() {
        for account in claude_list {
            let active = claude_active.as_deref() == Some(account.label.as_str());
            accounts.push(OAuthAccountSnapshot {
                provider_id: "claude",
                provider_name: "Anthropic (Claude)",
                label: account.label,
                email: account.email,
                username: None,
                account_id: None,
                project_id: None,
                subscription_type: account.subscription_type,
                expires_at_ms: Some(account.expires),
                active,
                valid: account.expires > now_ms,
                switchable: true,
            });
        }
    } else if let Ok(creds) = claude::load_credentials() {
        accounts.push(OAuthAccountSnapshot {
            provider_id: "claude",
            provider_name: "Anthropic (Claude)",
            label: "default".to_string(),
            email: None,
            username: None,
            account_id: None,
            project_id: None,
            subscription_type: creds.subscription_type,
            expires_at_ms: Some(creds.expires_at),
            active: true,
            valid: creds.expires_at > now_ms,
            switchable: false,
        });
    }

    let openai_active = codex::active_account_label();
    let openai_list = codex::list_accounts().unwrap_or_default();
    if !openai_list.is_empty() {
        for account in openai_list {
            let active = openai_active.as_deref() == Some(account.label.as_str());
            accounts.push(OAuthAccountSnapshot {
                provider_id: "openai",
                provider_name: "OpenAI (ChatGPT)",
                label: account.label,
                email: account.email,
                username: None,
                account_id: account.account_id,
                project_id: None,
                subscription_type: None,
                expires_at_ms: account.expires_at,
                active,
                valid: account.expires_at.is_none_or(|exp| exp > now_ms),
                switchable: true,
            });
        }
    } else if let Ok(creds) = codex::load_credentials() {
        accounts.push(OAuthAccountSnapshot {
            provider_id: "openai",
            provider_name: "OpenAI (ChatGPT)",
            label: "default".to_string(),
            email: None,
            username: None,
            account_id: creds.account_id,
            project_id: None,
            subscription_type: None,
            expires_at_ms: creds.expires_at,
            active: true,
            valid: creds.expires_at.is_none_or(|exp| exp > now_ms),
            switchable: false,
        });
    }

    if let Ok(tokens) = antigravity::load_tokens() {
        accounts.push(OAuthAccountSnapshot {
            provider_id: "antigravity",
            provider_name: "Antigravity",
            label: tokens
                .email
                .clone()
                .unwrap_or_else(|| "antigravity-oauth".to_string()),
            email: tokens.email.clone(),
            username: None,
            account_id: None,
            project_id: tokens.project_id.clone(),
            subscription_type: None,
            expires_at_ms: Some(tokens.expires_at),
            active: true,
            valid: !tokens.is_expired(),
            switchable: false,
        });
    }

    if let Ok(tokens) = gemini::load_tokens() {
        accounts.push(OAuthAccountSnapshot {
            provider_id: "gemini",
            provider_name: "Google Gemini",
            label: tokens
                .email
                .clone()
                .unwrap_or_else(|| "gemini-oauth".to_string()),
            email: tokens.email.clone(),
            username: None,
            account_id: None,
            project_id: None,
            subscription_type: None,
            expires_at_ms: Some(tokens.expires_at),
            active: true,
            valid: !tokens.is_expired(),
            switchable: false,
        });
    }

    if copilot::load_github_token().is_ok() {
        let username = copilot::saved_github_username();
        let label = username
            .as_ref()
            .map(|u| format!("@{u}"))
            .unwrap_or_else(|| "github-oauth".to_string());
        accounts.push(OAuthAccountSnapshot {
            provider_id: "copilot",
            provider_name: "GitHub Copilot",
            label,
            email: None,
            username,
            account_id: None,
            project_id: None,
            subscription_type: None,
            expires_at_ms: None,
            active: true,
            valid: true,
            switchable: false,
        });
    }

    if let Ok(tokens) = google::load_tokens() {
        accounts.push(OAuthAccountSnapshot {
            provider_id: "google",
            provider_name: "Google / Gmail",
            label: tokens
                .email
                .clone()
                .unwrap_or_else(|| "google-oauth".to_string()),
            email: tokens.email.clone(),
            username: None,
            account_id: None,
            project_id: None,
            subscription_type: Some(format!("{:?}", tokens.tier).to_ascii_lowercase()),
            expires_at_ms: Some(tokens.expires_at),
            active: true,
            valid: !tokens.is_expired(),
            switchable: false,
        });
    }

    if let Ok(tokens) = cursor::load_access_token_from_env_or_file() {
        accounts.push(OAuthAccountSnapshot {
            provider_id: "cursor",
            provider_name: "Cursor",
            label: tokens.source.to_string(),
            email: None,
            username: None,
            account_id: None,
            project_id: None,
            subscription_type: None,
            expires_at_ms: None,
            active: true,
            valid: true,
            switchable: false,
        });
    }

    accounts
}

/// Concise human-readable signed-in account summary for one provider descriptor.
pub fn account_summary_for_provider(provider: LoginProviderDescriptor) -> Option<String> {
    let provider_id = match provider.target {
        crate::provider_catalog::LoginProviderTarget::Claude => "claude",
        crate::provider_catalog::LoginProviderTarget::OpenAi => "openai",
        crate::provider_catalog::LoginProviderTarget::Antigravity => "antigravity",
        crate::provider_catalog::LoginProviderTarget::Gemini => "gemini",
        crate::provider_catalog::LoginProviderTarget::Copilot => "copilot",
        crate::provider_catalog::LoginProviderTarget::Google => "google",
        crate::provider_catalog::LoginProviderTarget::Cursor => "cursor",
        _ => return None,
    };

    let all = connected_oauth_accounts();
    let matching: Vec<_> = all
        .iter()
        .filter(|acc| acc.provider_id == provider_id)
        .collect();
    if matching.is_empty() {
        return None;
    }
    let active = matching
        .iter()
        .find(|acc| acc.active)
        .copied()
        .unwrap_or(matching[0]);
    let mut text = active.primary_identity();
    if active.label != text && !active.label.trim().is_empty() {
        text = format!("{} ({text})", active.label);
    }
    if let Some(project) = active
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        text = format!("{text} · {project}");
    } else if let Some(plan) = active
        .subscription_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        text = format!("{text} · {plan}");
    }
    if !active.valid {
        text = format!("{text} (expired)");
    }
    if matching.len() > 1 {
        text = format!("{text} (+{} more)", matching.len() - 1);
    }
    Some(text)
}

pub(super) fn cursor_source() -> Option<(AuthCredentialSource, String)> {
    if env_var_nonempty("CURSOR_ACCESS_TOKEN") || env_var_nonempty("CURSOR_API_KEY") {
        return Some((
            AuthCredentialSource::EnvironmentVariable,
            "CURSOR_ACCESS_TOKEN / CURSOR_API_KEY environment variable".to_string(),
        ));
    }
    if let Ok(file_path) = crate::alphacode_base::auth::cursor::cursor_auth_file_path()
        && file_path.exists()
        && crate::config::Config::external_auth_source_allowed_for_path(
            crate::alphacode_base::auth::cursor::CURSOR_AUTH_FILE_SOURCE_ID,
            &file_path,
        )
    {
        return Some((
            AuthCredentialSource::TrustedExternalFile,
            format!("trusted Cursor auth file ({})", file_path.display()),
        ));
    }
    if let Some(source) = crate::alphacode_base::auth::cursor::preferred_external_auth_source()
        && matches!(
            source,
            crate::alphacode_base::auth::cursor::ExternalCursorAuthSource::CursorVscdb
        )
        && let Ok(path) = source.path()
    {
        return Some((
            AuthCredentialSource::TrustedExternalAppState,
            format!("trusted Cursor app state ({})", path.display()),
        ));
    }
    if config_source(
        "CURSOR_API_KEY",
        "cursor.env",
        "~/.config/alphacode/cursor.env",
    )
    .is_some()
    {
        return config_source(
            "CURSOR_API_KEY",
            "cursor.env",
            "~/.config/alphacode/cursor.env",
        );
    }
    None
}

pub(super) fn copilot_source() -> Option<(AuthCredentialSource, String)> {
    if env_var_nonempty("COPILOT_GITHUB_TOKEN")
        || env_var_nonempty("GH_TOKEN")
        || env_var_nonempty("GITHUB_TOKEN")
    {
        return Some((
            AuthCredentialSource::EnvironmentVariable,
            "COPILOT_GITHUB_TOKEN / GH_TOKEN / GITHUB_TOKEN".to_string(),
        ));
    }

    for source in [
        crate::alphacode_base::auth::copilot::ExternalCopilotAuthSource::ConfigJson,
        crate::alphacode_base::auth::copilot::ExternalCopilotAuthSource::HostsJson,
        crate::alphacode_base::auth::copilot::ExternalCopilotAuthSource::AppsJson,
    ] {
        let path = source.path();
        if path.exists()
            && crate::config::Config::external_auth_source_allowed_for_path(
                source.source_id(),
                &path,
            )
        {
            return Some((
                AuthCredentialSource::TrustedExternalFile,
                format!("trusted Copilot file ({})", path.display()),
            ));
        }
    }

    if crate::alphacode_base::auth::external::load_copilot_oauth_token().is_some() {
        return Some((
            AuthCredentialSource::TrustedExternalFile,
            "trusted external auth import".to_string(),
        ));
    }

    crate::alphacode_base::auth::copilot::load_github_token()
        .ok()
        .map(|_| {
            (
                AuthCredentialSource::LocalCliSession,
                "gh CLI token fallback".to_string(),
            )
        })
}

pub(super) fn env_var_nonempty(key: &str) -> bool {
    std::env::var(key)
        .ok()
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false)
}

pub(super) fn config_file_has_key(file_name: &str, env_key: &str) -> bool {
    let Ok(config_dir) = crate::storage::app_config_dir() else {
        return false;
    };
    let path = config_dir.join(file_name);
    config_file_contains_assignment(&path, env_key)
}

pub(super) fn config_file_contains_assignment(path: &Path, env_key: &str) -> bool {
    let Ok(content) = std::fs::read_to_string(path) else {
        return false;
    };
    let prefix = format!("{env_key}=");
    content.lines().any(|line| {
        line.strip_prefix(&prefix)
            .map(|value| !value.trim().trim_matches('"').trim_matches('\'').is_empty())
            .unwrap_or(false)
    })
}

pub(super) fn api_key_available(env_key: &str, file_name: &str) -> bool {
    !crate::alphacode_provider_env::load_api_keys_from_env_or_config(env_key, file_name).is_empty()
}
