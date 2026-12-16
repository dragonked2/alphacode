#[path = "auth_account_commands.rs"]
mod auth_account_commands;
#[path = "auth_account_picker.rs"]
mod auth_account_picker;
#[path = "auth_types.rs"]
mod auth_types;
pub(crate) use self::auth_account_commands::{
    account_command_from_picker, execute_account_command_local, execute_account_command_remote,
    handle_account_command_remote, handle_auth_command, resolve_account_provider_descriptor,
    save_openai_fast_setting_local,
};
pub(super) use self::auth_types::{AccountCommand, PendingAccountInput, PendingLogin};

use super::*;
use crossterm::event::{KeyCode, KeyModifiers};
use std::sync::Arc;

const GRAPHROUTER_PRIVACY_NOTICE: &str = "\n\n⚠️ **Privacy note — GraphRouter**\n\n\
GraphRouter is a remote model service, not an on-device model. Alphacode sends your prompt and relevant conversation context to it; content from files you ask Alphacode to inspect may be included too.\n\n\
Because this is a free service, requests may be logged or retained, and its policies may allow them to be used to improve or train models. Alphacode cannot guarantee the service's data-handling practices.\n\n\
Please avoid sharing passwords, API keys, personal information, or confidential work. For sensitive data, switch to a local model or a provider whose privacy terms you trust.";

impl App {
    fn open_auth_browser(url: &str) -> bool {
        // Honors --no-browser/NO_BROWSER/ALPHACODE_NO_BROWSER and never opens real
        // browser windows from test binaries (login flows are exercised by TUI
        // tests; without this guard a test run pops OAuth pages on the
        // developer's desktop).
        super::helpers::open_path_or_url_detached(url).is_ok()
    }

    fn record_oauth_preflight(
        provider_id: &str,
        browser_opened: bool,
        callback_target: Option<&str>,
        callback_available: Option<bool>,
    ) -> String {
        let mut notices = Vec::new();
        if !browser_opened {
            crate::telemetry::record_auth_surface_blocked_reason(
                provider_id,
                "oauth",
                crate::alphacode_base::auth::login_diagnostics::AuthFailureReason::BrowserOpenFailed.label(),
            );
            notices.push("This machine could not open a browser automatically.".to_string());
        }
        if matches!(callback_available, Some(false)) {
            crate::telemetry::record_auth_surface_blocked_reason(
                provider_id,
                "oauth",
                crate::alphacode_base::auth::login_diagnostics::AuthFailureReason::CallbackPortUnavailable.label(),
            );
            if let Some(target) = callback_target {
                notices.push(format!(
                    "Local callback target {} is unavailable, so alphacode is using manual-safe paste completion instead.",
                    target
                ));
            } else {
                notices.push(
                    "The local callback listener is unavailable, so alphacode is using manual-safe paste completion instead."
                        .to_string(),
                );
            }
        }
        if !notices.is_empty() {
            notices.push(format!(
                "If login still fails, run alphacode auth doctor {} for a guided diagnosis.",
                provider_id
            ));
        }
        notices.join("\n")
    }

    pub(super) fn show_alphacode_subscription_status(&mut self) {
        let configured_key = crate::subscription_catalog::configured_api_key().is_some();
        let configured_base = crate::subscription_catalog::configured_api_base()
            .unwrap_or_else(|| crate::subscription_catalog::DEFAULT_ALPHACODE_API_BASE.to_string());
        let runtime_mode = crate::subscription_catalog::is_runtime_mode_enabled();
        let cached_tier = crate::subscription_catalog::cached_tier();

        let mut message = String::from("AlphaCode Subscription Status\n\n");
        message.push_str(&format!(
            "  - Credentials: {}\n",
            if configured_key {
                "configured"
            } else {
                "not configured (/login alphacode)"
            }
        ));
        message.push_str(&format!(
            "  - Router base: {}{}\n",
            configured_base,
            if crate::subscription_catalog::has_router_base() {
                ""
            } else {
                " (default)"
            }
        ));
        message.push_str(&format!(
            "  - Tier: {}\n",
            cached_tier
                .map(|tier| tier.display_name().to_string())
                .unwrap_or_else(|| "unknown (treated as Plus)".to_string())
        ));
        message.push_str(&format!(
            "  - Runtime mode: {}\n\n",
            if runtime_mode {
                "active for this session"
            } else {
                "inactive for this session"
            }
        ));

        message.push_str("Catalog\n\n");
        for model in crate::subscription_catalog::curated_models() {
            let default_suffix = if model.default_enabled {
                " (default)"
            } else {
                ""
            };
            let tier_suffix = if model.min_tier == crate::subscription_catalog::AlphacodeTier::Plus
            {
                String::new()
            } else {
                format!(" [{}]", model.min_tier.display_name())
            };
            message.push_str(&format!(
                "  - {} - {}{}{}\n      - {}\n      - {}\n",
                model.display_name,
                model.id,
                default_suffix,
                tier_suffix,
                crate::subscription_catalog::routing_policy_detail(model),
                model.note
            ));
        }

        message.push_str("\nTiers\n\n");
        for tier in crate::subscription_catalog::AlphacodeTier::ALL
            .iter()
            .copied()
        {
            message.push_str(&format!(
                "  - {} - ${}/mo retail, about ${:.2} usable inference budget\n",
                tier.display_name(),
                tier.retail_price_usd(),
                tier.usable_budget_usd()
            ));
        }

        if configured_key {
            message.push_str("\nFetching account status...");
        } else {
            message.push_str("\nLog in with /login alphacode to see account usage and tier.");
        }

        self.push_display_message(DisplayMessage::system(message));

        // With credentials present, fetch live account status (/v1/me) in the
        // background and surface it via a UiActivity card. Short timeout keeps
        // this responsive; offline failures degrade to a quiet log line.
        if configured_key {
            let session_id = self.session.id.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    match crate::subscription_api::fetch_subscription_me().await {
                        Ok(me) => {
                            let tier_label = me
                                .parsed_tier()
                                .map(|tier| tier.display_name().to_string())
                                .unwrap_or_else(|| me.tier.clone());
                            let resets = me
                                .usage
                                .resets_at
                                .as_deref()
                                .map(|at| format!(", resets {}", at))
                                .unwrap_or_default();
                            crate::bus::Bus::global().publish(crate::bus::BusEvent::UiActivity(
                                crate::bus::UiActivity::background(
                                    Some(session_id),
                                    format!(
                                        "AlphaCode Subscription Account\n\n  - Email: {}\n  - Tier: {} ({})\n  - Usage: ${:.2} of ${:.2}{}",
                                        me.email,
                                        tier_label,
                                        me.status,
                                        me.usage.used_usd,
                                        me.usage.budget_usd,
                                        resets
                                    ),
                                    Some("Subscription: account status loaded"),
                                ),
                            ));
                        }
                        Err(error) => {
                            let message = if error
                                .downcast_ref::<crate::subscription_api::AccountApiError>()
                                == Some(&crate::subscription_api::AccountApiError::Unauthorized)
                            {
                                let _ = crate::subscription_catalog::clear_account_credentials();
                                "Alphacode Account Status\n\nThe saved account key was revoked or expired. Local credentials were cleared. Use /account alphacode login to sign in again."
                                    .to_string()
                            } else {
                                format!(
                                    "Alphacode Account Status\n\nCould not load /v1/me: {}\n\nThe local credential was retained. Retry /account alphacode status, open /account alphacode manage, or use /account alphacode logout.",
                                    error
                                )
                            };
                            crate::bus::Bus::global().publish(crate::bus::BusEvent::UiActivity(
                                crate::bus::UiActivity::background(
                                    Some(session_id),
                                    message,
                                    Some("Alphacode account status unavailable"),
                                ),
                            ));
                        }
                    }
                });
            }
        }
    }

    pub(super) fn show_auth_status(&mut self) {
        let status = crate::alphacode_base::auth::AuthStatus::check();
        let validation = crate::alphacode_base::auth::validation::load_all();
        let icon = |state: crate::alphacode_base::auth::AuthState| match state {
            crate::alphacode_base::auth::AuthState::Available => "ok",
            crate::alphacode_base::auth::AuthState::Expired => "needs attention",
            crate::alphacode_base::auth::AuthState::NotConfigured => "not configured",
        };
        let providers = crate::provider_catalog::auth_status_login_providers();
        let mut rows: Vec<[String; 6]> = vec![[
            "Provider".to_string(),
            "Status".to_string(),
            "Account".to_string(),
            "Method".to_string(),
            "Health".to_string(),
            "Validation".to_string(),
        ]];
        for provider in providers {
            let assessment = status.assessment_for_provider(provider);
            rows.push([
                provider.display_name.to_string(),
                icon(assessment.state).to_string(),
                assessment
                    .account_summary
                    .as_deref()
                    .unwrap_or("-")
                    .to_string(),
                assessment.method_detail.to_string(),
                assessment.health_summary(),
                validation
                    .get(provider.id)
                    .map(crate::alphacode_base::auth::validation::format_record_label)
                    .unwrap_or_else(|| "not validated".to_string()),
            ]);
        }
        use unicode_width::UnicodeWidthStr;
        let mut widths = [0usize; 6];
        for row in &rows {
            for (i, cell) in row.iter().enumerate() {
                widths[i] = widths[i].max(cell.as_str().width());
            }
        }
        let mut message = String::from("Authentication Status:\n\n");
        for row in &rows {
            for (i, cell) in row.iter().enumerate() {
                if i == row.len() - 1 {
                    message.push_str(cell.trim_end());
                } else {
                    message.push_str(cell);
                    let padding = widths[i] - cell.as_str().width() + 2;
                    message.extend(std::iter::repeat_n(' ', padding));
                }
            }
            message.push('\n');
        }
        let oauth_accounts = crate::alphacode_base::auth::connected_oauth_accounts();
        if !oauth_accounts.is_empty() {
            message.push_str("\nSigned-in OAuth accounts:\n");
            for acc in oauth_accounts {
                let status_badge = match (acc.active, acc.valid) {
                    (true, true) => "active",
                    (true, false) => "active, expired",
                    (false, true) => "saved",
                    (false, false) => "saved, expired",
                };
                let extra = acc
                    .project_id
                    .as_deref()
                    .or(acc.subscription_type.as_deref())
                    .map(|s| format!(" ({s})"))
                    .unwrap_or_default();
                message.push_str(&format!(
                    "  - {}: {}{} [{}]\n",
                    acc.provider_name,
                    acc.primary_identity(),
                    extra,
                    status_badge
                ));
            }
        }
        message.push_str(
            "\nUse /login <provider> to authenticate. /login alphacode is for curated alphacode subscription access; /account opens the provider/account management center, /account <provider> settings shows provider-specific controls, and /auth doctor or /account <provider> doctor shows recovery steps.",
        );
        self.push_display_message(DisplayMessage::system(message));
    }

    pub(super) fn show_interactive_login(&mut self) {
        crate::telemetry::record_setup_step_once("login_picker_opened");
        self.open_login_picker_inline();
        self.set_status_notice("Login: choose a provider");
    }

    pub(super) fn show_interactive_logout(&mut self) {
        self.open_logout_picker_inline();
        self.set_status_notice("Logout: choose a provider");
    }

    pub(super) fn start_logout_provider(
        &mut self,
        provider: crate::provider_catalog::LoginProviderDescriptor,
    ) {
        use crate::alphacode_tui::provider_catalog::LoginProviderTarget;

        if matches!(provider.target, LoginProviderTarget::Alphacode) {
            self.start_alphacode_account_logout();
            return;
        }

        match crate::alphacode_base::auth::logout_login_provider(provider, None) {
            Ok(message) => {
                crate::alphacode_base::auth::AuthStatus::invalidate_cache();
                self.push_display_message(DisplayMessage::system(message));
                self.set_status_notice(format!("Logout: {}", provider.display_name));
            }
            Err(err) => {
                self.push_display_message(DisplayMessage::error(format!(
                    "Failed to log out of {}: {}",
                    provider.display_name, err
                )));
                self.set_status_notice("Logout failed");
            }
        }
    }

    pub(super) fn start_logout_all(&mut self) {
        let mut summary: Vec<String> = Vec::new();
        let mut errors: Vec<String> = Vec::new();

        match crate::alphacode_base::auth::claude::clear_accounts() {
            Ok(removed) if removed > 0 => summary.push(format!("{} Anthropic account(s)", removed)),
            Ok(_) => {}
            Err(err) => errors.push(format!("Anthropic: {}", err)),
        }
        match crate::alphacode_base::auth::codex::clear_accounts() {
            Ok(removed) if removed > 0 => summary.push(format!("{} OpenAI account(s)", removed)),
            Ok(_) => {}
            Err(err) => errors.push(format!("OpenAI: {}", err)),
        }

        Self::clear_api_key_logout_summary(
            &mut summary,
            &mut errors,
            "alphacode subscription API key",
            crate::subscription_catalog::ALPHACODE_API_KEY_ENV,
            crate::subscription_catalog::ALPHACODE_ENV_FILE,
        );
        for env_key in [
            crate::subscription_catalog::ALPHACODE_API_BASE_ENV,
            crate::subscription_catalog::ALPHACODE_ACCOUNT_ID_ENV,
            crate::subscription_catalog::ALPHACODE_ACCOUNT_EMAIL_ENV,
            crate::subscription_catalog::ALPHACODE_TIER_ENV,
        ] {
            if let Err(err) = crate::provider_catalog::save_env_value_to_env_file(
                env_key,
                crate::subscription_catalog::ALPHACODE_ENV_FILE,
                None,
            ) {
                errors.push(format!("alphacode subscription {}: {}", env_key, err));
            }
        }

        Self::clear_api_key_logout_summary(
            &mut summary,
            &mut errors,
            "Anthropic API key",
            "ANTHROPIC_API_KEY",
            "anthropic.env",
        );
        Self::clear_api_key_logout_summary(
            &mut summary,
            &mut errors,
            "OpenAI API key",
            "OPENAI_API_KEY",
            "openai.env",
        );
        Self::clear_api_key_logout_summary(
            &mut summary,
            &mut errors,
            "OpenRouter API key",
            "OPENROUTER_API_KEY",
            "openrouter.env",
        );
        Self::clear_api_key_logout_summary(
            &mut summary,
            &mut errors,
            "Bedrock API key",
            crate::provider::bedrock::API_KEY_ENV,
            crate::provider::bedrock::ENV_FILE,
        );
        Self::clear_api_key_logout_summary(
            &mut summary,
            &mut errors,
            "Azure OpenAI API key",
            crate::alphacode_base::auth::azure::API_KEY_ENV,
            crate::alphacode_base::auth::azure::ENV_FILE,
        );
        if let Err(err) = crate::provider_catalog::save_env_value_to_env_file(
            crate::alphacode_base::auth::azure::USE_ENTRA_ENV,
            crate::alphacode_base::auth::azure::ENV_FILE,
            None,
        ) {
            errors.push(format!("Azure OpenAI Entra config: {}", err));
        }
        for profile in crate::provider_catalog::openai_compatible_profiles() {
            let resolved = crate::provider_catalog::resolve_openai_compatible_profile(*profile);
            Self::clear_api_key_logout_summary(
                &mut summary,
                &mut errors,
                &format!("{} API key", resolved.display_name),
                &resolved.api_key_env,
                &resolved.env_file,
            );
            if let Err(err) = crate::provider_catalog::save_env_value_to_env_file(
                crate::provider_catalog::OPENAI_COMPAT_LOCAL_ENABLED_ENV,
                &resolved.env_file,
                None,
            ) {
                errors.push(format!(
                    "{} local endpoint config: {}",
                    resolved.display_name, err
                ));
            }
        }
        let cursor_configured = crate::alphacode_base::auth::cursor::load_api_key().is_ok();
        match crate::alphacode_base::auth::cursor::clear_api_key() {
            Ok(()) if cursor_configured => summary.push("Cursor API key".to_string()),
            Ok(()) => {}
            Err(err) => errors.push(format!("Cursor API key: {}", err)),
        }
        let antigravity_configured = crate::alphacode_base::auth::antigravity::tokens_path()
            .map(|p| p.exists())
            .unwrap_or(false);
        match crate::alphacode_base::auth::antigravity::clear_tokens() {
            Ok(()) if antigravity_configured => summary.push("Antigravity".to_string()),
            Ok(()) => {}
            Err(err) => errors.push(format!("Antigravity: {}", err)),
        }
        let google_configured = crate::alphacode_base::auth::google::tokens_path()
            .map(|p| p.exists())
            .unwrap_or(false);
        match crate::alphacode_base::auth::google::clear_tokens() {
            Ok(()) if google_configured => summary.push("Google / Gmail".to_string()),
            Ok(()) => {}
            Err(err) => errors.push(format!("Google / Gmail: {}", err)),
        }
        let copilot_hosts =
            crate::alphacode_base::auth::copilot::ExternalCopilotAuthSource::HostsJson.path();
        let copilot_configured = copilot_hosts.exists();
        match crate::alphacode_base::auth::copilot::clear_tokens() {
            Ok(()) if copilot_configured => summary.push("GitHub Copilot".to_string()),
            Ok(()) => {}
            Err(err) => errors.push(format!("GitHub Copilot: {}", err)),
        }
        let gemini_configured = crate::alphacode_base::auth::gemini::tokens_path()
            .map(|p| p.exists())
            .unwrap_or(false);
        match crate::alphacode_base::auth::gemini::clear_tokens() {
            Ok(()) if gemini_configured => summary.push("Gemini".to_string()),
            Ok(()) => {}
            Err(err) => errors.push(format!("Gemini: {}", err)),
        }

        crate::alphacode_base::auth::AuthStatus::invalidate_cache();

        let message = if summary.is_empty() {
            "No automated logins to clear.".to_string()
        } else {
            format!("Logged out of: {}.", summary.join(", "))
        };
        self.push_display_message(DisplayMessage::system(message));

        if errors.is_empty() {
            self.set_status_notice("Logout: all providers");
        } else {
            self.push_display_message(DisplayMessage::error(format!(
                "Some logouts failed: {}",
                errors.join("; ")
            )));
            self.set_status_notice("Logout: completed with errors");
        }
    }

    fn clear_api_key_login(env_key: &str, env_file: &str) -> anyhow::Result<()> {
        crate::provider_catalog::save_env_value_to_env_file(env_key, env_file, None)
    }

    fn clear_api_key_logout_summary(
        summary: &mut Vec<String>,
        errors: &mut Vec<String>,
        label: &str,
        env_key: &str,
        env_file: &str,
    ) {
        let configured =
            crate::provider_catalog::load_env_value_from_env_or_config(env_key, env_file).is_some();
        match Self::clear_api_key_login(env_key, env_file) {
            Ok(()) if configured => summary.push(label.to_string()),
            Ok(()) => {}
            Err(err) => errors.push(format!("{}: {}", label, err)),
        }
    }

    pub(super) fn start_login_provider(
        &mut self,
        provider: crate::provider_catalog::LoginProviderDescriptor,
    ) {
        crate::telemetry::record_provider_selected(provider.id);
        crate::logging::event_info(
            "login_started",
            vec![
                ("provider_id", provider.id.to_string()),
                ("auth_kind", provider.auth_kind.label().to_string()),
            ],
        );
        match provider.target {
            crate::provider_catalog::LoginProviderTarget::AutoImport => {
                match crate::external_auth::pending_external_auth_review_candidates() {
                    Ok(candidates) if candidates.is_empty() => {
                        self.push_display_message(DisplayMessage::system(
                            "No importable external logins were found.".to_string(),
                        ));
                        self.set_status_notice("Login: no external imports found");
                    }
                    Ok(candidates) => {
                        self.push_display_message(DisplayMessage::system(
                            crate::external_auth::format_external_auth_review_candidates_markdown(
                                &candidates,
                            ),
                        ));
                        self.set_status_notice("Login: choose sources to import");
                        self.pending_login = Some(PendingLogin::AutoImportSelection { candidates });
                    }
                    Err(err) => {
                        self.push_display_message(DisplayMessage::error(format!(
                            "Failed to inspect external login sources: {}",
                            err
                        )));
                        self.set_status_notice("Login: auto import failed");
                    }
                }
            }
            crate::provider_catalog::LoginProviderTarget::Alphacode => self.start_alphacode_login(),
            crate::provider_catalog::LoginProviderTarget::Claude => self.start_claude_login(),
            crate::provider_catalog::LoginProviderTarget::ClaudeApiKey => {
                self.start_anthropic_api_key_login()
            }
            crate::provider_catalog::LoginProviderTarget::AgentRouterAnthropic => {
                self.start_agentrouter_anthropic_login()
            }
            crate::provider_catalog::LoginProviderTarget::OpenAi => self.start_openai_login(),
            crate::provider_catalog::LoginProviderTarget::OpenAiApiKey => {
                self.start_openai_api_key_login()
            }
            crate::provider_catalog::LoginProviderTarget::OpenRouter => {
                self.start_openrouter_login()
            }
            crate::provider_catalog::LoginProviderTarget::Bedrock => self.start_bedrock_login(),
            crate::provider_catalog::LoginProviderTarget::Azure => self.start_azure_login(),
            crate::provider_catalog::LoginProviderTarget::OpenAiCompatible(profile) => {
                self.start_openai_compatible_profile_login(profile)
            }
            crate::provider_catalog::LoginProviderTarget::OrcaRouterOAuth => {
                self.start_orcarouter_oauth_login()
            }
            crate::provider_catalog::LoginProviderTarget::Cursor => self.start_cursor_login(),
            crate::provider_catalog::LoginProviderTarget::Copilot => self.start_copilot_login(),
            crate::provider_catalog::LoginProviderTarget::Gemini => self.start_gemini_login(),
            crate::provider_catalog::LoginProviderTarget::Antigravity => {
                self.start_antigravity_login()
            }
            crate::provider_catalog::LoginProviderTarget::Muse => {
                // Try the signed-in browser session first; a session export can
                // still be imported from the CLI when the bridge sees no login.
                crate::telemetry::record_auth_started("muse", "account_session");
                self.push_display_message(DisplayMessage::system(
                    "Muse.ai — looking for a signed-in https://muse.ai/ session in your browser. "
                        .to_string()
                        + "If none is found, run `alphacode login --provider muse` to import a session export.",
                ));
                self.set_status_notice("Login: connecting Muse.ai...");
                let task = async move {
                    let captured =
                        crate::alphacode_muse::login::capture_from_browser("muse-login").await;
                    let (success, message) = match captured {
                        Ok(true) => (
                            true,
                            "Muse.ai connected from your browser session.".to_string(),
                        ),
                        Ok(false) => (
                            false,
                            "No signed-in muse.ai session was found in the browser. Sign in at https://muse.ai/ and retry, or run `alphacode login --provider muse` to import a session export.".to_string(),
                        ),
                        Err(error) => (false, format!("Muse login failed: {error:#}")),
                    };
                    Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                        provider: "muse".to_string(),
                        success,
                        message,
                    }));
                };
                // Reachable from a synchronous key handler; a bare `tokio::spawn`
                // panics when no runtime is entered.
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(task);
                } else if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    std::thread::spawn(move || {
                        runtime.block_on(task);
                    });
                }
            }
            crate::provider_catalog::LoginProviderTarget::Google => {
                crate::telemetry::record_auth_surface_blocked(
                    provider.id,
                    provider.auth_kind.label(),
                );
                self.push_display_message(DisplayMessage::error(
                    "Google/Gmail login is only available from the CLI right now. Run alphacode login --provider google."
                        .to_string(),
                ));
            }
        }
    }

    fn begin_pending_login(&mut self, pending: PendingLogin) {
        if let Some((provider, method)) = pending.telemetry_context() {
            crate::telemetry::record_auth_started(&provider, &method);
        }
        self.pending_login = Some(pending);
    }
}

#[cfg(test)]
#[path = "auth/privacy_notice_tests.rs"]
mod privacy_notice_tests;

#[path = "auth/claude_login.rs"]
mod claude_login;

#[path = "auth/subscription_login.rs"]
mod subscription_login;

#[path = "auth/account_switching.rs"]
mod account_switching;

#[path = "auth/openai_login.rs"]
mod openai_login;

#[path = "auth/google_login.rs"]
mod google_login;

#[path = "auth/credential_login.rs"]
mod credential_login;

#[path = "auth/login_input.rs"]
mod login_input;
use login_input::antigravity_input_requires_state_validation;

#[path = "auth/runtime_activation.rs"]
mod runtime_activation;
