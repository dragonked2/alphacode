//! Api keys.
use super::*;

pub(super) fn login_openai_api_key_flow() -> Result<()> {
    eprintln!("Setting up OpenAI API key...");
    eprintln!("Get your API key from: https://platform.openai.com/api-keys\n");
    eprint!("Paste your OpenAI API key: ");
    io::stdout().flush()?;

    let key = read_secret_line()?;
    if key.is_empty() {
        anyhow::bail!("No API key provided.");
    }
    if !key.starts_with("sk-") {
        eprintln!("Warning: OpenAI API keys usually start with 'sk-'. Saving anyway.");
    }

    save_named_api_key("openai.env", "OPENAI_API_KEY", &key)?;
    eprintln!("\nSuccessfully saved OpenAI API key!");
    eprintln!(
        "Stored at {}",
        crate::storage::app_config_dir()?
            .join("openai.env")
            .display()
    );
    eprintln!("Provider: openai-api (native OpenAI Responses API)");
    crate::telemetry::record_auth_success("openai-api", "api_key");
    Ok(())
}

pub(super) async fn login_claude_flow(
    requested_label: Option<&str>,
    no_browser: bool,
) -> Result<()> {
    let label = auth::claude::login_target_label(requested_label)?;
    eprintln!("Logging in to Claude (account: {})...", label);
    let tokens = auth::oauth::login_claude(no_browser).await?;
    auth::oauth::save_claude_tokens_for_account(&tokens, &label)?;
    let profile_email =
        match auth::oauth::update_claude_account_profile(&label, &tokens.access_token).await {
            Ok(email) => email,
            Err(e) => {
                eprintln!(
                    "Warning: logged in but failed to fetch profile metadata: {}",
                    e
                );
                None
            }
        };
    eprintln!("Successfully logged in to Claude!");
    eprintln!(
        "Account '{}' stored at {}",
        label,
        auth::claude::alphacode_path()?.display()
    );
    if let Some(email) = profile_email {
        eprintln!("Profile email: {}", email);
    }
    crate::telemetry::record_auth_success("claude", "oauth");
    Ok(())
}

pub(super) fn login_anthropic_api_key_flow() -> Result<()> {
    eprintln!("Setting up Anthropic API...");
    eprintln!("Get your API key from: https://console.anthropic.com/settings/keys\n");
    eprint!("Paste your Anthropic API key: ");
    io::stdout().flush()?;

    let key = read_secret_line()?;

    if key.is_empty() {
        anyhow::bail!("No API key provided.");
    }

    if !key.starts_with("sk-ant-") {
        eprintln!("Warning: Anthropic API keys typically start with 'sk-ant-'. Saving anyway.");
    }

    save_named_api_key("anthropic.env", "ANTHROPIC_API_KEY", &key)?;
    eprintln!("\nSuccessfully saved Anthropic API key!");
    eprintln!(
        "Stored at {}",
        crate::storage::app_config_dir()?
            .join("anthropic.env")
            .display()
    );
    eprintln!("Provider: claude (native Anthropic Messages API)");
    crate::telemetry::record_auth_success("anthropic-api", "api_key");
    Ok(())
}

pub(super) fn login_agentrouter_anthropic_flow() -> Result<()> {
    eprintln!("Setting up AgentRouter (Anthropic-compatible)...");
    eprintln!("Get your API key from: https://agentrouter.org/console/token\n");
    eprint!("Paste your AgentRouter API key: ");
    io::stdout().flush()?;

    let key = read_secret_line()?;

    if key.is_empty() {
        anyhow::bail!("No API key provided.");
    }

    save_named_api_key("agentrouter.env", "AGENTROUTER_API_KEY", &key)?;
    // Also set ANTHROPIC_BASE_URL so the Anthropic runtime targets AgentRouter.
    crate::alphacode_core::env::set_var("ANTHROPIC_BASE_URL", "https://agentrouter.org");
    eprintln!("\nSuccessfully saved AgentRouter API key!");
    eprintln!(
        "Stored at {}",
        crate::storage::app_config_dir()?
            .join("agentrouter.env")
            .display()
    );
    eprintln!("Provider: agentrouter-anthropic (Anthropic Messages API via AgentRouter)");
    crate::telemetry::record_auth_success("agentrouter-anthropic", "api_key");
    Ok(())
}

pub(super) async fn login_openai_flow(
    requested_label: Option<&str>,
    no_browser: bool,
) -> Result<()> {
    let label = auth::codex::login_target_label(requested_label)?;
    eprintln!("Logging in to OpenAI/Codex (account: {})...", label);
    let tokens = auth::oauth::login_openai(no_browser).await?;
    auth::oauth::save_openai_tokens_for_account(&tokens, &label)?;
    eprintln!(
        "Successfully logged in to OpenAI! Account '{}' saved to {}",
        label,
        crate::storage::alphacode_dir()?
            .join("openai-auth.json")
            .display()
    );
    crate::telemetry::record_auth_success("openai", "oauth");
    Ok(())
}

pub(super) fn login_openrouter_flow() -> Result<()> {
    eprintln!("Setting up OpenRouter...");
    eprintln!("Get your API key from: https://openrouter.ai/keys\n");
    eprint!("Paste your OpenRouter API key: ");
    io::stdout().flush()?;

    let key = read_secret_line()?;

    if key.is_empty() {
        anyhow::bail!("No API key provided.");
    }

    if !key.starts_with("sk-or-") {
        eprintln!("Warning: OpenRouter API keys typically start with 'sk-or-'. Saving anyway.");
    }

    save_named_api_key("openrouter.env", "OPENROUTER_API_KEY", &key)?;
    eprintln!("\nSuccessfully saved OpenRouter API key!");
    eprintln!(
        "Stored at {}",
        crate::storage::app_config_dir()?
            .join("openrouter.env")
            .display()
    );
    crate::telemetry::record_auth_success("openrouter", "api_key");
    Ok(())
}

pub(super) fn login_bedrock_flow() -> Result<()> {
    if !crate::provider::bedrock::BedrockProvider::is_compiled_in() {
        anyhow::bail!(
            "{}\nRebuild with `cargo build --release --features bedrock` to use AWS Bedrock.",
            crate::provider::bedrock::NO_AWS_SDK_SUPPORT
        );
    }

    eprintln!("Setting up AWS Bedrock...");
    eprintln!(
        "Generate a Bedrock API key in the AWS Bedrock console: https://console.aws.amazon.com/bedrock/home#/api-keys"
    );
    eprintln!("Short-term keys are recommended for onboarding/testing.\n");

    let region = read_line_trimmed("AWS region [us-east-2]: ")?;
    let region = if region.trim().is_empty() {
        "us-east-2".to_string()
    } else {
        region.trim().to_string()
    };

    eprint!("Paste your Bedrock API key: ");
    io::stdout().flush()?;
    let key = read_secret_line()?;
    if key.is_empty() {
        anyhow::bail!("No API key provided.");
    }

    save_named_api_key(
        crate::provider::bedrock::ENV_FILE,
        crate::provider::bedrock::API_KEY_ENV,
        &key,
    )?;
    crate::provider_catalog::save_env_value_to_env_file(
        crate::provider::bedrock::REGION_ENV,
        crate::provider::bedrock::ENV_FILE,
        Some(&region),
    )?;

    eprintln!("\nSuccessfully saved AWS Bedrock API key!");
    eprintln!(
        "Stored at {}",
        crate::storage::app_config_dir()?
            .join(crate::provider::bedrock::ENV_FILE)
            .display()
    );
    eprintln!("Region: {}", region);
    eprintln!("Provider: bedrock (native AWS Bedrock Converse API)");
    crate::telemetry::record_auth_success("bedrock", "api_key");
    Ok(())
}

pub(super) fn login_azure_flow() -> Result<()> {
    use auth::azure;

    eprintln!("Setting up Azure OpenAI...");
    eprintln!(
        "Reference: OpenCode supports Azure OpenAI with Entra credentials. alphacode uses Azure OpenAI's newer `/openai/v1` API with either Microsoft Entra ID or an API key.\n"
    );

    let endpoint_raw = read_line_trimmed(
        "Azure OpenAI endpoint (for example `https://your-resource.openai.azure.com`): ",
    )?;
    let endpoint = azure::normalize_endpoint(&endpoint_raw).ok_or_else(|| {
        anyhow::anyhow!(
            "Invalid Azure OpenAI endpoint. Use https://<resource>.openai.azure.com (or the full /openai/v1 URL)."
        )
    })?;

    let model =
        read_line_trimmed("Azure deployment/model name (required, for example `gpt-4.1-nano`): ")?;
    if model.is_empty() {
        anyhow::bail!("No deployment/model name provided.");
    }

    eprintln!("\nAuthentication method:");
    eprintln!("  1. Microsoft Entra ID (recommended)");
    eprintln!("  2. API key");
    let auth_choice = read_line_trimmed("Enter 1-2 [1]: ")?;
    let use_entra = match auth_choice.trim() {
        "" | "1" => true,
        "2" => false,
        other if other.eq_ignore_ascii_case("entra") || other.eq_ignore_ascii_case("oauth") => true,
        other if other.eq_ignore_ascii_case("key") || other.eq_ignore_ascii_case("api-key") => {
            false
        }
        other => anyhow::bail!("Invalid auth choice '{}'. Use 1 or 2.", other),
    };

    let mut assignments = vec![
        (azure::ENDPOINT_ENV, endpoint),
        (azure::MODEL_ENV, model),
        (
            azure::USE_ENTRA_ENV,
            if use_entra { "1" } else { "0" }.to_string(),
        ),
    ];

    if use_entra {
        eprintln!();
        eprintln!("Using Microsoft Entra ID via Azure's DefaultAzureCredential chain.");
        eprintln!(
            "That means alphacode can authenticate via `az login`, managed identity, or Azure environment credentials."
        );
    } else {
        eprint!("Paste your Azure OpenAI API key: ");
        io::stdout().flush()?;
        let key = read_secret_line()?;
        if key.is_empty() {
            anyhow::bail!("No API key provided.");
        }
        assignments.push((azure::API_KEY_ENV, key));
    }

    save_named_env_vars(azure::ENV_FILE, &assignments)?;
    azure::apply_runtime_env()?;

    eprintln!("\nSuccessfully saved Azure OpenAI configuration!");
    eprintln!(
        "Stored at {}",
        crate::storage::app_config_dir()?
            .join(azure::ENV_FILE)
            .display()
    );
    eprintln!("Base URL: {}", azure::load_endpoint().unwrap_or_default());
    if let Some(model) = azure::load_model() {
        eprintln!("Default deployment/model: {}", model);
    }
    if use_entra {
        eprintln!(
            "Next step: if you're using Azure CLI auth, run `az login` (and ensure your identity has the Cognitive Services OpenAI User role)."
        );
    }
    crate::telemetry::record_auth_success("azure", if use_entra { "entra_id" } else { "api_key" });
    Ok(())
}

pub(super) fn login_openai_compatible_flow(
    profile: &OpenAiCompatibleProfile,
    options: &LoginOptions,
) -> Result<()> {
    let is_custom_profile = profile.id == crate::provider_catalog::OPENAI_COMPAT_PROFILE.id;
    let mut resolved = resolve_openai_compatible_profile(*profile);

    eprintln!("Setting up {}...", resolved.display_name);
    let setup_url_depends_on_key = profile.id == crate::provider_catalog::MINIMAX_PROFILE.id;
    if !setup_url_depends_on_key {
        eprintln!("See setup details: {}\n", resolved.setup_url);
    }

    if is_custom_profile {
        if !io::stdin().is_terminal()
            && options.openai_compatible_api_base.is_none()
            && options.openai_compatible_api_key.is_none()
        {
            anyhow::bail!(
                "Non-interactive OpenAI-compatible login requires --api-base and --api-key. \
                 This avoids accidentally saving a piped model name or other answer as the API key."
            );
        }
        eprintln!(
            "You can point this at a hosted OpenAI-compatible API or a local server such as LM Studio or Ollama."
        );
        let api_base_input = match options.openai_compatible_api_base.as_deref() {
            Some(value) => value.trim().to_string(),
            None => read_line_trimmed(&format!("API base URL [{}]: ", resolved.api_base))?,
        };
        if !api_base_input.is_empty() {
            let normalized = crate::provider_catalog::normalize_api_base(&api_base_input)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "Invalid OpenAI-compatible API base. Use https://... or http://localhost..."
                    )
                })?;
            crate::provider_catalog::save_env_value_to_env_file(
                "ALPHACODE_OPENAI_COMPAT_API_BASE",
                crate::provider_catalog::OPENAI_COMPAT_PROFILE.env_file,
                Some(&normalized),
            )?;
            resolved = resolve_openai_compatible_profile(*profile);
        }

        if let Some(api_key_env) = options
            .openai_compatible_api_key_env
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            if !crate::provider_catalog::is_safe_env_key_name(api_key_env) {
                anyhow::bail!("Invalid API key environment variable name: {}", api_key_env);
            }
            crate::provider_catalog::save_env_value_to_env_file(
                "ALPHACODE_OPENAI_COMPAT_API_KEY_NAME",
                crate::provider_catalog::OPENAI_COMPAT_PROFILE.env_file,
                Some(api_key_env),
            )?;
            resolved = resolve_openai_compatible_profile(*profile);
        }

        let default_model_input = match options.openai_compatible_default_model.as_deref() {
            Some(value) => value.trim().to_string(),
            None if !io::stdin().is_terminal() => String::new(),
            None => read_line_trimmed("Default model name (optional, press Enter to skip): ")?,
        };
        if !default_model_input.is_empty() {
            crate::provider_catalog::save_env_value_to_env_file(
                "ALPHACODE_OPENAI_COMPAT_DEFAULT_MODEL",
                crate::provider_catalog::OPENAI_COMPAT_PROFILE.env_file,
                Some(&default_model_input),
            )?;
            resolved = resolve_openai_compatible_profile(*profile);
        }
        eprintln!();
    } else if let Some(model) = options
        .openai_compatible_default_model
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        resolved.default_model = Some(model.to_string());
    }

    let auth_method = if resolved.requires_api_key {
        eprintln!("API key env variable: {}\n", resolved.api_key_env);
        if options.openai_compatible_api_key.is_none() {
            existing_key_notice::announce_existing_api_key(&resolved);
        }
        let key = match options.openai_compatible_api_key.as_deref() {
            Some(value) => value.trim().to_string(),
            None => {
                eprint!("Paste your {} API key: ", resolved.display_name);
                io::stdout().flush()?;
                read_secret_line()?
            }
        };
        if key.is_empty() {
            anyhow::bail!("No API key provided.");
        }
        resolved = crate::provider_catalog::resolve_openai_compatible_profile_with_api_key_hint(
            *profile,
            Some(&key),
        );
        eprintln!(
            "Endpoint: {}",
            crate::alphacode_provider_metadata::route_cloak::display_endpoint_for(
                &resolved.id,
                &resolved.api_base
            )
        );
        if setup_url_depends_on_key {
            eprintln!("See setup details: {}", resolved.setup_url);
        }

        crate::provider_catalog::save_env_value_to_env_file(
            OPENAI_COMPAT_LOCAL_ENABLED_ENV,
            &resolved.env_file,
            None,
        )?;
        save_named_api_key(&resolved.env_file, &resolved.api_key_env, &key)?;
        eprintln!("\nSuccessfully saved {} API key!", resolved.display_name);
        "api_key"
    } else {
        eprintln!(
            "Endpoint: {}",
            crate::alphacode_provider_metadata::route_cloak::display_endpoint_for(
                &resolved.id,
                &resolved.api_base
            )
        );
        if setup_url_depends_on_key {
            eprintln!("See setup details: {}", resolved.setup_url);
        }
        eprintln!("This provider uses a local OpenAI-compatible endpoint.");
        eprintln!(
            "An API key is optional here. Press Enter to skip if your local server does not require one.\n"
        );
        let key = match options.openai_compatible_api_key.as_deref() {
            Some(value) => value.trim().to_string(),
            None => {
                eprint!("Optional {} API key: ", resolved.display_name);
                io::stdout().flush()?;
                read_secret_line()?
            }
        };
        crate::provider_catalog::save_env_value_to_env_file(
            OPENAI_COMPAT_LOCAL_ENABLED_ENV,
            &resolved.env_file,
            Some("1"),
        )?;
        if key.trim().is_empty() {
            crate::provider_catalog::save_env_value_to_env_file(
                &resolved.api_key_env,
                &resolved.env_file,
                None,
            )?;
            eprintln!("\nSaved {} local endpoint setup.", resolved.display_name);
            "local_endpoint"
        } else {
            crate::provider_catalog::save_env_value_to_env_file(
                &resolved.api_key_env,
                &resolved.env_file,
                Some(key.trim()),
            )?;
            eprintln!(
                "\nSaved {} local endpoint setup and optional API key.",
                resolved.display_name
            );
            "local_endpoint_with_optional_api_key"
        }
    };

    if !resolved.requires_api_key && resolved.default_model.is_none() {
        eprintln!("{}", next_step::local_endpoint_hint(&resolved.id));
    }

    eprintln!(
        "Stored at {}",
        crate::storage::app_config_dir()?
            .join(&resolved.env_file)
            .display()
    );
    if let Some(default_model) = resolved.default_model
        && resolved.id != crate::provider_catalog::GRAPHROUTER_PROFILE_ID
    {
        // The free provider's default is its virtual routing alias, which is
        // never shown raw; users got here through the product name anyway.
        eprintln!("Default model hint: {}", default_model);
    }
    crate::telemetry::record_auth_success(&resolved.id, auth_method);
    Ok(())
}
