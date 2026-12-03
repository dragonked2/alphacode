//! Credential policy.
use super::*;

pub(super) fn provider_label_for_api_key_env(env_key: &str) -> String {
    if env_key == "OPENROUTER_API_KEY" {
        return "OpenRouter".to_string();
    }

    crate::provider_catalog::openai_compatible_profiles()
        .iter()
        .find_map(|profile| {
            let resolved = resolve_openai_compatible_profile(*profile);
            (resolved.api_key_env == env_key).then_some(resolved.display_name)
        })
        .unwrap_or_else(|| env_key.to_string())
}

pub(super) fn provider_login_hint_for_api_key_env(env_key: &str) -> String {
    if env_key == "OPENROUTER_API_KEY" {
        return "alphacode login --provider openrouter".to_string();
    }

    crate::provider_catalog::openai_compatible_profiles()
        .iter()
        .find_map(|profile| {
            let resolved = resolve_openai_compatible_profile(*profile);
            (resolved.api_key_env == env_key)
                .then(|| format!("alphacode login --provider {}", resolved.id))
        })
        .unwrap_or_else(|| "alphacode login".to_string())
}

pub(super) fn ensure_external_api_key_auth_allowed_for_explicit_choice(
    env_key: &str,
) -> Result<()> {
    if direct_api_key_configured_for_env(env_key) {
        return Ok(());
    }
    let Some(source) = auth::external::preferred_unconsented_api_key_source_for_env(env_key) else {
        // No API key configured and no external auth source found.
        // Bail so the model command doesn't show models for an unconfigured provider.
        let provider_name = provider_label_for_api_key_env(env_key);
        let login_hint = provider_login_hint_for_api_key_env(env_key);
        anyhow::bail!(
            "No API key configured for {}. Run `{}` to authenticate, or set the {} environment variable.",
            provider_name,
            login_hint,
            env_key
        );
    };
    let path = source.path()?;
    let provider_name = provider_label_for_api_key_env(env_key);
    let login_hint = provider_login_hint_for_api_key_env(env_key);
    if !can_prompt_for_external_auth() {
        anyhow::bail!(external_auth_blocked_message(
            &provider_name,
            source.display_name(),
            &path,
            &login_hint,
        ));
    }
    if prompt_to_trust_external_auth(&provider_name, source.display_name(), &path)? {
        auth::external::trust_external_auth_source(source)?;
        return Ok(());
    }
    anyhow::bail!(
        "Skipped trusting external {} credentials. Run `{}` to authenticate alphacode directly.",
        provider_name,
        login_hint
    )
}

pub(super) fn direct_api_key_configured_for_env(env_key: &str) -> bool {
    let env_key = env_key.trim();
    if env_key.is_empty() {
        return false;
    }
    if std::env::var(env_key)
        .ok()
        .map(|key| !key.trim().is_empty())
        .unwrap_or(false)
    {
        return true;
    }

    crate::provider_catalog::openai_compatible_profiles()
        .iter()
        .filter_map(|profile| {
            let resolved = resolve_openai_compatible_profile(*profile);
            (resolved.api_key_env == env_key).then_some(resolved.env_file)
        })
        .any(|env_file| direct_env_file_contains_key(env_key, &env_file))
}

pub(super) fn direct_env_file_contains_key(env_key: &str, env_file: &str) -> bool {
    if !crate::provider_catalog::is_safe_env_file_name(env_file) {
        return false;
    }
    let Some(config_dir) = crate::storage::app_config_dir().ok() else {
        return false;
    };
    let path = config_dir.join(env_file);
    let Ok(content) = std::fs::read_to_string(path) else {
        return false;
    };
    let prefix = format!("{}=", env_key);
    content.lines().any(|line| {
        line.strip_prefix(&prefix)
            .map(|key| !key.trim().trim_matches('"').trim_matches('\'').is_empty())
            .unwrap_or(false)
    })
}

pub(super) fn maybe_enable_external_api_key_auth_for_auto(
    has_other_provider: bool,
) -> Result<bool> {
    if provider::openrouter::has_credentials() {
        return Ok(true);
    }
    if has_other_provider {
        return Ok(false);
    }

    for (env_key, _) in crate::provider_catalog::openrouter_like_api_key_sources() {
        let Some(source) = auth::external::preferred_unconsented_api_key_source_for_env(&env_key)
        else {
            continue;
        };
        let path = source.path()?;
        let provider_name = provider_label_for_api_key_env(&env_key);
        let login_hint = provider_login_hint_for_api_key_env(&env_key);
        if !can_prompt_for_external_auth() {
            crate::logging::warn(&external_auth_blocked_message(
                &provider_name,
                source.display_name(),
                &path,
                &login_hint,
            ));
            return Ok(false);
        }
        if prompt_to_trust_external_auth(&provider_name, source.display_name(), &path)? {
            auth::external::trust_external_auth_source(source)?;
            return Ok(provider::openrouter::has_credentials());
        }
        return Ok(false);
    }

    Ok(false)
}

pub(super) fn maybe_prompt_for_generic_oauth_source(
    provider_name: &str,
    source: Option<auth::external::ExternalAuthSource>,
    login_hint: &str,
    auto: bool,
    validation: impl Fn() -> bool,
) -> Result<bool> {
    let Some(source) = source else {
        return Ok(false);
    };
    let path = source.path()?;
    if !can_prompt_for_external_auth() {
        if auto {
            crate::logging::warn(&external_auth_blocked_message(
                provider_name,
                source.display_name(),
                &path,
                login_hint,
            ));
            return Ok(false);
        }
        anyhow::bail!(external_auth_blocked_message(
            provider_name,
            source.display_name(),
            &path,
            login_hint,
        ));
    }
    if prompt_to_trust_external_auth(provider_name, source.display_name(), &path)? {
        auth::external::trust_external_auth_source(source)?;
        return Ok(if auto { validation() } else { true });
    }
    Ok(false)
}

pub(super) fn ensure_openai_auth_allowed_for_explicit_choice() -> Result<()> {
    if auth::codex::load_credentials().is_ok() {
        return Ok(());
    }

    if maybe_prompt_for_generic_oauth_source(
        "OpenAI/Codex",
        auth::external::preferred_unconsented_openai_oauth_source(),
        "alphacode login --provider openai",
        false,
        || auth::codex::load_credentials().is_ok(),
    )? {
        return Ok(());
    }

    if !auth::codex::has_unconsented_legacy_credentials() {
        return Ok(());
    }

    let path = auth::codex::legacy_auth_file_path()?;

    if !can_prompt_for_external_auth() {
        anyhow::bail!(external_auth_blocked_message(
            "OpenAI/Codex",
            "Codex",
            &path,
            "alphacode login --provider openai"
        ));
    }

    if prompt_to_trust_external_auth("OpenAI/Codex", "Codex", &path)? {
        auth::codex::trust_legacy_auth_for_future_use()?;
        return Ok(());
    }

    anyhow::bail!(
        "Skipped trusting existing ~/.codex/auth.json credentials. Run `alphacode login --provider openai` to authenticate alphacode directly."
    )
}

pub(super) fn maybe_enable_legacy_codex_auth_for_auto(has_other_provider: bool) -> Result<bool> {
    if auth::codex::load_credentials().is_ok() {
        return Ok(true);
    }

    if let Some(source) = auth::external::preferred_unconsented_openai_oauth_source() {
        if has_other_provider {
            return Ok(false);
        }
        return maybe_prompt_for_generic_oauth_source(
            "OpenAI/Codex",
            Some(source),
            "alphacode login --provider openai",
            true,
            || auth::codex::load_credentials().is_ok(),
        );
    }

    if !auth::codex::has_unconsented_legacy_credentials() {
        return Ok(false);
    }

    if has_other_provider {
        return Ok(false);
    }

    let path = auth::codex::legacy_auth_file_path()?;

    if !can_prompt_for_external_auth() {
        crate::logging::warn(&external_auth_blocked_message(
            "OpenAI/Codex",
            "Codex",
            &path,
            "alphacode login --provider openai",
        ));
        return Ok(false);
    }

    if prompt_to_trust_external_auth("OpenAI/Codex", "Codex", &path)? {
        auth::codex::trust_legacy_auth_for_future_use()?;
        return Ok(auth::codex::load_credentials().is_ok());
    }

    Ok(false)
}

pub(super) fn ensure_claude_auth_allowed_for_explicit_choice() -> Result<()> {
    if auth::claude::load_credentials().is_ok() {
        return Ok(());
    }

    if maybe_prompt_for_generic_oauth_source(
        "Claude",
        auth::external::preferred_unconsented_anthropic_oauth_source(),
        "alphacode login --provider claude",
        false,
        || auth::claude::load_credentials().is_ok(),
    )? {
        return Ok(());
    }

    let Some(source) = auth::claude::has_unconsented_external_auth() else {
        return Ok(());
    };
    let path = source.path()?;
    if !can_prompt_for_external_auth() {
        anyhow::bail!(external_auth_blocked_message(
            "Claude",
            source.display_name(),
            &path,
            "alphacode login --provider claude"
        ));
    }
    if prompt_to_trust_external_auth("Claude", source.display_name(), &path)? {
        auth::claude::trust_external_auth_source(source)?;
        return Ok(());
    }
    anyhow::bail!(
        "Skipped trusting external Claude credentials. Run `alphacode login --provider claude` to authenticate alphacode directly."
    )
}

pub(super) fn maybe_enable_claude_auth_for_auto(has_other_provider: bool) -> Result<bool> {
    if auth::claude::load_credentials().is_ok() {
        return Ok(true);
    }

    if let Some(source) = auth::external::preferred_unconsented_anthropic_oauth_source() {
        if has_other_provider {
            return Ok(false);
        }
        return maybe_prompt_for_generic_oauth_source(
            "Claude",
            Some(source),
            "alphacode login --provider claude",
            true,
            || auth::claude::load_credentials().is_ok(),
        );
    }

    let Some(source) = auth::claude::has_unconsented_external_auth() else {
        return Ok(false);
    };
    if has_other_provider {
        return Ok(false);
    }
    let path = source.path()?;
    if !can_prompt_for_external_auth() {
        crate::logging::warn(&external_auth_blocked_message(
            "Claude",
            source.display_name(),
            &path,
            "alphacode login --provider claude",
        ));
        return Ok(false);
    }
    if prompt_to_trust_external_auth("Claude", source.display_name(), &path)? {
        auth::claude::trust_external_auth_source(source)?;
        return Ok(auth::claude::load_credentials().is_ok());
    }
    Ok(false)
}

pub(super) fn ensure_gemini_auth_allowed_for_explicit_choice() -> Result<()> {
    // An official Gemini Developer API key (GEMINI_API_KEY) authenticates
    // directly against generativelanguage.googleapis.com and needs no OAuth
    // consent flow, so allow it without further prompting.
    if auth::gemini::has_api_key() {
        return Ok(());
    }
    if auth::gemini::load_tokens().is_ok() {
        return Ok(());
    }

    if maybe_prompt_for_generic_oauth_source(
        "Gemini",
        auth::external::preferred_unconsented_gemini_oauth_source(),
        "alphacode login --provider gemini",
        false,
        || auth::gemini::load_tokens().is_ok(),
    )? {
        return Ok(());
    }

    if !auth::gemini::has_unconsented_cli_auth() {
        return Ok(());
    }
    let path = auth::gemini::gemini_cli_oauth_path()?;
    if !can_prompt_for_external_auth() {
        anyhow::bail!(external_auth_blocked_message(
            "Gemini",
            "Gemini CLI",
            &path,
            "alphacode login --provider gemini"
        ));
    }
    if prompt_to_trust_external_auth("Gemini", "Gemini CLI", &path)? {
        auth::gemini::trust_cli_auth_for_future_use()?;
        return Ok(());
    }
    anyhow::bail!(
        "Skipped trusting Gemini CLI credentials. Run `alphacode login --provider gemini` to authenticate alphacode directly."
    )
}

pub(super) fn maybe_enable_gemini_auth_for_auto(has_other_provider: bool) -> Result<bool> {
    // A configured Gemini Developer API key is sufficient on its own.
    if auth::gemini::has_api_key() {
        return Ok(true);
    }
    if auth::gemini::load_tokens().is_ok() {
        return Ok(true);
    }

    if let Some(source) = auth::external::preferred_unconsented_gemini_oauth_source() {
        if has_other_provider {
            return Ok(false);
        }
        return maybe_prompt_for_generic_oauth_source(
            "Gemini",
            Some(source),
            "alphacode login --provider gemini",
            true,
            || auth::gemini::load_tokens().is_ok(),
        );
    }

    if !auth::gemini::has_unconsented_cli_auth() {
        return Ok(false);
    }
    if has_other_provider {
        return Ok(false);
    }
    let path = auth::gemini::gemini_cli_oauth_path()?;
    if !can_prompt_for_external_auth() {
        crate::logging::warn(&external_auth_blocked_message(
            "Gemini",
            "Gemini CLI",
            &path,
            "alphacode login --provider gemini",
        ));
        return Ok(false);
    }
    if prompt_to_trust_external_auth("Gemini", "Gemini CLI", &path)? {
        auth::gemini::trust_cli_auth_for_future_use()?;
        return Ok(auth::gemini::load_tokens().is_ok());
    }
    Ok(false)
}

pub(super) fn ensure_antigravity_auth_allowed_for_explicit_choice() -> Result<()> {
    if auth::antigravity::load_tokens().is_ok() {
        return Ok(());
    }

    if maybe_prompt_for_generic_oauth_source(
        "Antigravity",
        auth::external::preferred_unconsented_antigravity_oauth_source(),
        "alphacode login --provider antigravity",
        false,
        || auth::antigravity::load_tokens().is_ok(),
    )? {
        return Ok(());
    }

    Ok(())
}

pub(super) fn ensure_copilot_auth_allowed_for_explicit_choice() -> Result<()> {
    if auth::copilot::load_github_token().is_ok() {
        return Ok(());
    }
    let Some(source) = auth::copilot::has_unconsented_external_auth() else {
        return Ok(());
    };
    let path = source.path();
    if !can_prompt_for_external_auth() {
        anyhow::bail!(external_auth_blocked_message(
            "GitHub Copilot",
            source.display_name(),
            &path,
            "alphacode login --provider copilot"
        ));
    }
    if prompt_to_trust_external_auth("GitHub Copilot", source.display_name(), &path)? {
        auth::copilot::trust_external_auth_source(source)?;
        return Ok(());
    }
    anyhow::bail!(
        "Skipped trusting external Copilot credentials. Run `alphacode login --provider copilot` to authenticate alphacode directly."
    )
}

pub(super) fn maybe_enable_copilot_auth_for_auto(has_other_provider: bool) -> Result<bool> {
    if auth::copilot::load_github_token().is_ok() {
        return Ok(true);
    }
    let Some(source) = auth::copilot::has_unconsented_external_auth() else {
        return Ok(false);
    };
    if has_other_provider {
        return Ok(false);
    }
    let path = source.path();
    if !can_prompt_for_external_auth() {
        crate::logging::warn(&external_auth_blocked_message(
            "GitHub Copilot",
            source.display_name(),
            &path,
            "alphacode login --provider copilot",
        ));
        return Ok(false);
    }
    if prompt_to_trust_external_auth("GitHub Copilot", source.display_name(), &path)? {
        auth::copilot::trust_external_auth_source(source)?;
        return Ok(auth::copilot::load_github_token().is_ok());
    }
    Ok(false)
}

pub(super) fn ensure_cursor_auth_allowed_for_explicit_choice() -> Result<()> {
    if auth::cursor::has_cursor_native_auth() || auth::cursor::has_cursor_api_key() {
        return Ok(());
    }
    let Some(source) = auth::cursor::has_unconsented_external_auth() else {
        return Ok(());
    };
    let path = source.path()?;
    if !can_prompt_for_external_auth() {
        anyhow::bail!(external_auth_blocked_message(
            "Cursor",
            source.display_name(),
            &path,
            "alphacode login --provider cursor"
        ));
    }
    if prompt_to_trust_external_auth("Cursor", source.display_name(), &path)? {
        auth::cursor::trust_external_auth_source(source)?;
        return Ok(());
    }
    anyhow::bail!(
        "Skipped trusting external Cursor credentials. Run `alphacode login --provider cursor` to authenticate alphacode directly."
    )
}

pub(super) fn maybe_enable_cursor_auth_for_auto(has_other_provider: bool) -> Result<bool> {
    if auth::cursor::has_cursor_native_auth() || auth::cursor::has_cursor_api_key() {
        return Ok(true);
    }
    let Some(source) = auth::cursor::has_unconsented_external_auth() else {
        return Ok(false);
    };
    if has_other_provider {
        return Ok(false);
    }
    let path = source.path()?;
    if !can_prompt_for_external_auth() {
        crate::logging::warn(&external_auth_blocked_message(
            "Cursor",
            source.display_name(),
            &path,
            "alphacode login --provider cursor",
        ));
        return Ok(false);
    }
    if prompt_to_trust_external_auth("Cursor", source.display_name(), &path)? {
        auth::cursor::trust_external_auth_source(source)?;
        return Ok(auth::cursor::has_cursor_native_auth());
    }
    Ok(false)
}
