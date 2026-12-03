//! Bootstrap auth.
use super::*;

pub(crate) async fn maybe_prompt_server_bootstrap_login(
    provider_choice: &ProviderChoice,
) -> Result<()> {
    startup_profile::mark("cred_check_start");

    // Normal interactive launches perform onboarding inside the TUI, and an
    // explicit provider choice never needs auto-detection here. Avoid probing
    // every credential backend unless the caller explicitly opted into the
    // legacy headless CLI bootstrap flow. On Windows those reads may trigger
    // expensive security-product inspection even when credentials are already
    // configured, delaying every cold launch before the server is spawned.
    let cli_bootstrap_requested = std::env::var_os("ALPHACODE_CLI_BOOTSTRAP_LOGIN").is_some();
    if !should_detect_cli_bootstrap_credentials(provider_choice, cli_bootstrap_requested) {
        startup_profile::mark("cred_check_done");
        return Ok(());
    }

    let cred_state = detect_bootstrap_credentials().await;
    startup_profile::mark("cred_check_done");

    // Onboarding now happens entirely inside the TUI. We deliberately do *not*
    // run the blocking CLI "Approve sources" import prompt or the
    // "Choose a provider" selection menu here: a brand-new user launches
    // straight into the TUI, which detects the missing credentials and walks
    // them through login / external-auth import / model selection in the guided
    // first-run flow. The server is happy to spawn unauthenticated and the TUI
    // drives `/login` from there.
    //
    // The only thing left to honor at the CLI layer is an explicit headless
    // bootstrap (e.g. CI / non-interactive provisioning), which opts in via the
    // `ALPHACODE_CLI_BOOTSTRAP_LOGIN` env var.
    if cred_state.has_any {
        return Ok(());
    }

    if auth::AuthStatus::has_any_untrusted_external_auth() {
        let _ = provider_init::maybe_run_external_auth_auto_import_flow().await?;
        if detect_bootstrap_credentials().await.has_any {
            return Ok(());
        }
    }

    let provider = provider_init::prompt_login_provider_selection(
        &provider_catalog::server_bootstrap_login_providers(),
        "No credentials found. Let's log in!\n\nChoose a provider:",
    )?;
    login::run_login_provider(provider, None, login::LoginOptions::default()).await?;
    provider_init::apply_login_provider_profile_env(provider);
    output::stderr_blank_line();

    Ok(())
}

pub(super) fn should_detect_cli_bootstrap_credentials(
    provider_choice: &ProviderChoice,
    cli_bootstrap_requested: bool,
) -> bool {
    cli_bootstrap_requested && *provider_choice == ProviderChoice::Auto
}

pub(super) async fn detect_bootstrap_credentials() -> BootstrapCredentialState {
    let (has_claude, has_openai) = tokio::join!(
        tokio::task::spawn_blocking(|| auth::claude::load_credentials().is_ok()),
        tokio::task::spawn_blocking(|| auth::codex::load_credentials().is_ok()),
    );
    let has_claude = has_claude.unwrap_or(false);
    let has_openai = has_openai.unwrap_or(false);
    let has_openrouter = provider::openrouter::has_credentials();
    let has_copilot = auth::copilot::has_copilot_credentials();
    let has_api_key = std::env::var("ANTHROPIC_API_KEY").is_ok()
        || std::env::var("ALPHACODE_ANTHROPIC_API_KEY").is_ok();

    BootstrapCredentialState {
        has_any: has_claude || has_openai || has_openrouter || has_copilot || has_api_key,
    }
}
