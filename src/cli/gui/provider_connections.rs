//! Desktop authentication reuses the CLI in an isolated, cancellable child.
//! Credentials travel over stdin, never command-line arguments or GUI settings.
use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use serde::Serialize;
use serde_json::{Value, json};
use std::process::Stdio;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::provider_catalog::{
    LoginProviderAuthKind, LoginProviderDescriptor, LoginProviderTarget,
};

static AUTH_COMPLETED_EPOCH: AtomicU64 = AtomicU64::new(0);

fn connection_active(phase: &str) -> bool {
    matches!(phase, "connecting" | "waiting_input")
}

async fn send_initial_input<W: AsyncWrite + Unpin>(
    stdin: &mut Option<W>,
    input: &str,
    interactive: bool,
) -> std::io::Result<()> {
    if let Some(pipe) = stdin.as_mut() {
        pipe.write_all(input.as_bytes()).await?;
        pipe.flush().await?;
    }
    if !interactive {
        stdin.take();
    }
    Ok(())
}

pub(super) fn auth_completed_epoch() -> u64 {
    AUTH_COMPLETED_EPOCH.load(Ordering::Acquire)
}

pub(super) fn bump_auth_completed_epoch() {
    AUTH_COMPLETED_EPOCH.fetch_add(1, Ordering::Release);
}

#[derive(Clone, Default, Serialize)]
pub(super) struct ConnectionStatus {
    pub provider: String,
    pub phase: String,
    pub detail: String,
}

#[derive(Default)]
pub(super) struct ProviderConnections {
    status: Arc<Mutex<ConnectionStatus>>,
    input: Option<mpsc::Sender<String>>,
    cancel: Option<mpsc::Sender<()>>,
}

fn provider_for_id(id: &str) -> Option<LoginProviderDescriptor> {
    // Resolve by id/alias rather than from the visible list: an opt-in provider
    // (the free gateway) is hidden from `cli_login_providers()` until revealed,
    // but must still resolve for direct lookups such as this one.
    crate::provider_catalog::resolve_login_provider(id)
        .filter(|provider| provider.target != LoginProviderTarget::AutoImport)
}

fn supports_key(provider: LoginProviderDescriptor) -> bool {
    matches!(
        provider.auth_kind,
        LoginProviderAuthKind::ApiKey | LoginProviderAuthKind::Hybrid
    ) || matches!(
        provider.target,
        LoginProviderTarget::OpenAi | LoginProviderTarget::Claude | LoginProviderTarget::Gemini
    )
}

fn supports_browser(provider: LoginProviderDescriptor) -> bool {
    matches!(
        provider.auth_kind,
        LoginProviderAuthKind::OAuth | LoginProviderAuthKind::DeviceCode
    )
}

fn initial_answers(
    provider: LoginProviderDescriptor,
    method: &str,
    key: &str,
    base: Option<&str>,
    setup: &str,
) -> Result<String> {
    if setup.len() > 1000
        || setup.contains(['\r', '\n'])
        || base.is_some_and(|v| v.contains(['\r', '\n']))
    {
        bail!("Enter single-line configuration values");
    }
    match provider.target {
        LoginProviderTarget::Azure => {
            let endpoint = base
                .and_then(crate::alphacode_base::auth::azure::normalize_endpoint)
                .context("Enter a valid Azure OpenAI endpoint")?;
            if setup.trim().is_empty() {
                bail!("Enter the Azure deployment/model name");
            }
            Ok(format!("{endpoint}\n{}\n2\n{key}\n", setup.trim()))
        }
        LoginProviderTarget::Bedrock => Ok(format!("{}\n{key}\n", setup.trim())),
        LoginProviderTarget::OpenAiCompatible(profile)
            if profile.id == crate::provider_catalog::OPENAI_COMPAT_PROFILE.id
                && base.is_none_or(|v| v.trim().is_empty()) =>
        {
            bail!("Enter the API endpoint for this compatible provider")
        }
        _ if method == "oauth" => Ok(String::new()),
        _ => Ok(format!("{key}\n")),
    }
}

fn login_arguments(
    provider: LoginProviderDescriptor,
    method: &str,
    base: Option<&str>,
) -> Result<Vec<String>> {
    use super::super::provider_init::{ProviderChoice, choice_for_login_provider};
    let choice = match (provider.target, method) {
        (LoginProviderTarget::OpenAi, "api_key") => ProviderChoice::OpenaiApi,
        (LoginProviderTarget::Claude, "api_key") => ProviderChoice::AnthropicApi,
        (_, "api_key") if supports_key(provider) => {
            choice_for_login_provider(provider).context("This provider has no CLI login")?
        }
        (_, "oauth") if supports_browser(provider) => {
            choice_for_login_provider(provider).context("This provider has no browser login")?
        }
        (_, "local") if provider.auth_kind == LoginProviderAuthKind::Local => {
            choice_for_login_provider(provider).context("This endpoint has no CLI setup")?
        }
        _ => bail!("This sign-in method is not supported by the selected provider"),
    };
    let name = choice
        .to_possible_value()
        .context("Invalid provider")?
        .get_name()
        .to_owned();
    let mut args = vec![
        "--no-update".into(),
        "--no-selfdev".into(),
        "login".into(),
        name,
    ];
    if let Some(base) = base.filter(|base| !base.trim().is_empty()) {
        if !matches!(
            provider.target,
            LoginProviderTarget::OpenAiCompatible(_) | LoginProviderTarget::Azure
        ) {
            bail!("A custom endpoint is only supported by compatible providers");
        }
        let url = url::Url::parse(base.trim()).context("Enter a valid endpoint URL")?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            bail!("Use an HTTP(S) endpoint without embedded credentials");
        }
        if !matches!(provider.target, LoginProviderTarget::Azure) {
            args.extend(["--api-base".into(), url.to_string()]);
        }
    }
    Ok(args)
}

/// Whether connecting `provider` with `method` genuinely requires the user
/// to type an API key. Credential requirements are per provider: an
/// OpenAI-compatible profile declares its own (`requires_api_key`), and the
/// CLI login flow already treats the key as optional for keyless profiles —
/// the desktop must not demand one the CLI itself would never ask for.
fn provider_requires_api_key(provider: &LoginProviderDescriptor, method: &str) -> bool {
    if method != "api_key" {
        return false;
    }
    match provider.target {
        LoginProviderTarget::OpenAiCompatible(profile) => profile.requires_api_key,
        _ => true,
    }
}

/// What `ProviderConnections::start` should do with a connect request,
/// decided up front so the rules are testable without spawning a sign-in.
#[derive(Debug, PartialEq, Eq)]
enum ConnectGate {
    /// Run the CLI sign-in flow.
    Proceed,
    /// The provider is already configured and no new key was typed: keep the
    /// stored credential and report success without a fresh sign-in.
    AlreadyConfigured,
    /// Refuse with a user-facing reason.
    Reject(String),
}

fn connect_gate(
    provider: &LoginProviderDescriptor,
    method: &str,
    key: &str,
    already_configured: bool,
) -> ConnectGate {
    if provider.target == LoginProviderTarget::Bedrock
        && !crate::provider::bedrock::BedrockProvider::is_compiled_in()
    {
        return ConnectGate::Reject(crate::provider::bedrock::NO_AWS_SDK_SUPPORT.to_string());
    }
    if key.len() > 16_000 || key.contains(['\r', '\n']) {
        return ConnectGate::Reject("Enter a single-line API key".to_string());
    }
    if method == "api_key" && key.trim().is_empty() {
        if !provider_requires_api_key(provider, method) {
            return ConnectGate::Proceed;
        }
        if already_configured {
            return ConnectGate::AlreadyConfigured;
        }
        return ConnectGate::Reject("Enter an API key".to_string());
    }
    ConnectGate::Proceed
}

impl ProviderConnections {
    pub fn status(&self) -> ConnectionStatus {
        self.status
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    pub fn providers(&self) -> Value {
        let status = crate::alphacode_base::auth::AuthStatus::check();
        let providers: Vec<_> = crate::provider_catalog::cli_login_providers().into_iter()
            .filter(|provider| provider.target != LoginProviderTarget::AutoImport)
            .filter(|provider| super::super::provider_init::choice_for_login_provider(*provider).is_some())
            .map(|provider| {
                let assessment = status.assessment_for_provider(provider);
                json!({"id": provider.id, "name": provider.display_name,
                    "configured": assessment.is_configured(),
                    "account": assessment.account_summary,
                    "detail": assessment.health_summary(),
                    "oauth": supports_browser(provider), "api_key": supports_key(provider),
                    "key_required": provider_requires_api_key(&provider, "api_key"),
                    "local": provider.auth_kind == LoginProviderAuthKind::Local,
                    "endpoint": matches!(provider.target, LoginProviderTarget::OpenAiCompatible(_) | LoginProviderTarget::Azure),
                    "setup_label": match provider.target { LoginProviderTarget::Azure => "Deployment/model name (required)", LoginProviderTarget::Bedrock => "AWS region (default: us-east-2)", _ => "" }})
            }).collect();
        json!({"ok": true, "providers": providers, "connection": self.status()})
    }

    pub fn start(
        &mut self,
        id: &str,
        method: &str,
        key: String,
        base: Option<&str>,
        setup: &str,
    ) -> Result<()> {
        if connection_active(&self.status().phase) {
            bail!("Finish or cancel the current sign-in first");
        }
        let provider = provider_for_id(id).context("Unknown provider")?;
        let args = login_arguments(provider, method, base)?;
        let already_configured = crate::alphacode_base::auth::AuthStatus::check()
            .assessment_for_provider(provider)
            .is_configured();
        match connect_gate(&provider, method, &key, already_configured) {
            ConnectGate::Proceed => {}
            ConnectGate::AlreadyConfigured => {
                // Saving an already-connected provider without typing a new
                // key keeps the stored credential — the settings UI has
                // always promised "leave blank to keep"; honour it instead
                // of failing with "Enter an API key".
                crate::alphacode_base::auth::AuthStatus::invalidate_cached_status();
                bump_auth_completed_epoch();
                *self.status.lock().unwrap_or_else(|e| e.into_inner()) = ConnectionStatus {
                    provider: id.into(),
                    phase: "completed".into(),
                    detail: "Already connected — your saved credential was kept.".into(),
                };
                return Ok(());
            }
            ConnectGate::Reject(reason) => bail!("{reason}"),
        }
        let initial_input = initial_answers(provider, method, &key, base, setup)?;
        let mut command = tokio::process::Command::new(std::env::current_exe()?);
        command
            .args(args)
            .env("ALPHACODE_GUI_BROWSER_LOGIN", "1")
            .env("ALPHACODE_GUI_LOGIN_METHOD", method)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let mut child = command
            .spawn()
            .context("Could not start provider sign-in")?;
        let stdin = child
            .stdin
            .take()
            .context("Sign-in input pipe is unavailable")?;
        let secrets = Arc::new(Mutex::new(vec![key.clone()]));
        let stdout = child
            .stdout
            .take()
            .context("Sign-in output pipe is unavailable")?;
        let stderr = child
            .stderr
            .take()
            .context("Sign-in output pipe is unavailable")?;
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = ConnectionStatus {
            provider: id.into(),
            phase: "connecting".into(),
            detail: if method == "oauth" {
                "Complete sign-in in your browser. Device codes appear here."
            } else {
                "Connecting using the CLI credential store…"
            }
            .into(),
        };
        // Shared with the supervisor task: false the moment the child is reaped
        // (including its timeout/cancel kill), so output buffered at exit cannot
        // leave a stale `waiting_input` prompt on screen.
        let running = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut out = tokio::spawn(read_progress(
            stdout,
            self.status.clone(),
            secrets.clone(),
            method != "api_key",
            running.clone(),
        ));
        let mut err = tokio::spawn(read_progress(
            stderr,
            self.status.clone(),
            secrets.clone(),
            method != "api_key",
            running.clone(),
        ));
        let (input, mut inputs) = mpsc::channel::<String>(4);
        let (cancel, mut cancels) = mpsc::channel::<()>(1);
        self.input = Some(input);
        self.cancel = Some(cancel);
        let status = self.status.clone();
        let interactive = method != "api_key";

        tokio::spawn(async move {
            // Key setup has all its answers up front. Close the pipe afterwards:
            // an unexpected extra CLI prompt must see EOF, not wait ten minutes.
            let mut stdin = Some(stdin);
            let timeout = tokio::time::sleep(std::time::Duration::from_secs(if interactive {
                600
            } else {
                60
            }));
            tokio::pin!(timeout);
            // Do not run the initial write as a `select!` branch. `select!`
            // cancels losing futures, while `write_all` may already have sent
            // a prefix; taking the input before awaiting would then silently
            // lose the unsent suffix. Finish this one-time write before
            // observing child exit, prompts, or cancellation.
            let initial_write = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                send_initial_input(&mut stdin, &initial_input, interactive),
            )
            .await;
            let (phase, detail) = if !matches!(initial_write, Ok(Ok(()))) {
                let _ = child.kill().await;
                let _ = child.wait().await;
                (
                    "failed",
                    "Could not send credentials to the CLI sign-in process.",
                )
            } else {
                loop {
                    tokio::select! {
                        result = child.wait() => break match result {
                            Ok(exit) if exit.success() => ("completed", "Sign-in finished. Review the refreshed provider status below."),
                            _ => ("failed", "Sign-in did not complete. Review the provider message and try again."),
                        },
                        Some(value) = inputs.recv() => {
                            secrets.lock().unwrap_or_else(|e| e.into_inner()).push(value.clone());
                            let Some(pipe) = stdin.as_mut() else { continue; };
                            if pipe.write_all(format!("{value}\n").as_bytes()).await.is_err() {
                                let _ = child.kill().await;
                                break ("failed", "The sign-in input pipe closed.");
                            }
                            let _ = pipe.flush().await;
                            let mut state = status.lock().unwrap_or_else(|e| e.into_inner());
                            if state.phase == "waiting_input" { state.phase = "connecting".into(); }
                        },
                        _ = cancels.recv() => { let _ = child.kill().await; break ("cancelled", "Sign-in cancelled."); },
                        _ = &mut timeout => { let _ = child.kill().await; break ("failed", "Sign-in timed out. Start again when ready."); },
                    }
                }
            };
            // The child has been reaped (normally or by kill): stop letting the
            // readers promote a buffered prompt to `waiting_input`.
            running.store(false, Ordering::Release);
            // A browser or helper may inherit the child's output pipes.
            if tokio::time::timeout(std::time::Duration::from_secs(1), async {
                let _ = tokio::join!(&mut out, &mut err);
            })
            .await
            .is_err()
            {
                out.abort();
                err.abort();
            }
            crate::alphacode_base::auth::AuthStatus::invalidate_cached_status();
            // The CLI saves credentials before live validation. A failed or
            // cancelled validation can therefore still change the model catalog.
            bump_auth_completed_epoch();
            let mut status = status.lock().unwrap_or_else(|e| e.into_inner());
            status.phase = phase.into();
            if phase == "completed" || phase == "cancelled" {
                status.detail = detail.into();
            } else if status.detail == "Credentials saved. Checking provider and model readiness…"
            {
                status.detail = format!(
                    "{detail}\nCredentials were saved, but provider/model readiness could not be verified. Check the endpoint and model access, or run alphacode auth-test for details."
                );
            } else {
                status.detail = format!("{detail}\n{}", status.detail);
            }
        });
        Ok(())
    }

    pub async fn send_input(&self, value: &str) -> Result<()> {
        if value.len() > 16_000 || value.contains(['\r', '\n']) {
            bail!("Enter one verification code or answer");
        }
        if !connection_active(&self.status().phase) {
            bail!("No sign-in is waiting for input");
        }
        self.input
            .as_ref()
            .context("No sign-in is active")?
            .send(value.into())
            .await
            .context("Sign-in has finished")
    }

    pub async fn cancel(&self) {
        if let Some(cancel) = &self.cancel {
            let _ = cancel.send(()).await;
        }
    }

    pub fn accounts(&self) -> Value {
        let snapshots = crate::alphacode_base::auth::connected_oauth_accounts();
        let mut active_map = serde_json::Map::new();
        let accounts: Vec<Value> = snapshots
            .into_iter()
            .map(|acc| {
                let identity = acc.primary_identity();
                if acc.active && !active_map.contains_key(acc.provider_id) {
                    active_map.insert(acc.provider_id.to_string(), json!(identity));
                }
                json!({
                    "provider": acc.provider_id,
                    "provider_name": acc.provider_name,
                    "label": acc.label,
                    "email": acc.email,
                    "username": acc.username,
                    "account_id": acc.account_id,
                    "project_id": acc.project_id,
                    "subscription_type": acc.subscription_type,
                    "expires_at": acc.expires_at_ms.map(|ts| ts.to_string()),
                    "active": acc.active,
                    "valid": acc.valid,
                    "switchable": acc.switchable,
                })
            })
            .collect();
        let alphacode_configured = crate::subscription_catalog::configured_api_key().is_some();

        json!({
            "ok": true,
            "action": "account_list",
            "accounts": accounts,
            "active": active_map,
            "alphacode_configured": alphacode_configured,
        })
    }

    pub fn switch_account(&self, provider: &str, label: &str) -> Result<(String, Value)> {
        let label = label.trim();
        if label.is_empty() {
            bail!("Account label is required");
        }
        let canonical = match provider.trim().to_ascii_lowercase().as_str() {
            "claude" | "anthropic" => {
                crate::alphacode_base::auth::claude::set_active_account(label)?;
                "claude".to_string()
            }
            "openai" | "codex" => {
                crate::alphacode_base::auth::codex::set_active_account(label)?;
                "openai".to_string()
            }
            other => bail!("Multi-account switching is not supported for provider `{other}`"),
        };
        crate::alphacode_base::auth::AuthStatus::invalidate_cached_status();
        Ok((
            canonical.clone(),
            json!({
                "ok": true,
                "action": "account_switch",
                "provider": canonical,
                "label": label,
            }),
        ))
    }

    pub fn logout(&mut self, id: &str, label: Option<&str>) -> Result<Value> {
        if connection_active(&self.status().phase) && self.status().provider == id {
            bail!("Cancel the active sign-in before signing out");
        }
        let provider = provider_for_id(id.trim()).context("Unknown provider")?;
        let message = crate::alphacode_base::auth::logout_login_provider(provider, label)?;
        bump_auth_completed_epoch();
        {
            let mut status = self
                .status
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if status.provider == provider.id {
                *status = ConnectionStatus::default();
            }
        }
        Ok(json!({
            "ok": true,
            "action": "provider_logout",
            "provider": provider.id,
            "label": label.map(str::trim).filter(|value| !value.is_empty()),
            "message": message,
        }))
    }
}

/// Whether a chunk of forwarded CLI output shows the sign-in process waiting
/// for the user to type something.
///
/// The cues are the literal prompt strings the login flows emit immediately
/// before `read_line` (`src/cli/login.rs`): the manual OAuth callback paste, the
/// Google client-id/secret paste, the numbered `Choose [1/2]` menus, and the
/// "Press Enter when…" pauses. Detecting them lets the desktop surface an input
/// box instead of a spinner that never resolves.
///
/// Deliberately **excluded**: the device-flow `Enter code: XXXX` line. The
/// device flow polls the provider and never reads stdin, so treating it as a
/// prompt would offer an input box with nothing to type into.
const INPUT_PROMPT_CUES: &[&str] = &[
    "callback url",
    "authorization code",
    "verification code",
    "paste the full",
    "paste your",
    "paste your google",
    "paste client id",
    "choose [",
    "press enter",
];

fn stdin_prompt_seen(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    INPUT_PROMPT_CUES.iter().any(|cue| lower.contains(cue))
}

async fn read_progress(
    mut reader: impl AsyncRead + Unpin,
    state: Arc<Mutex<ConnectionStatus>>,
    secrets: Arc<Mutex<Vec<String>>>,
    show_output: bool,
    alive: Arc<std::sync::atomic::AtomicBool>,
) {
    let mut buffer = [0; 1024];
    // Detecting a prompt that straddles two reads requires looking at the
    // stream, not just the latest chunk: keep a bounded tail of prior text.
    let mut tail = String::new();
    while let Ok(size) = reader.read(&mut buffer).await {
        if size == 0 {
            break;
        }
        let text =
            crate::message::strip_ansi_escape_sequences(&String::from_utf8_lossy(&buffer[..size]));
        // API-key output is never forwarded verbatim, including partial keys.
        // Only expose fixed milestones so runtime validation is not a silent spinner.
        if !show_output {
            tail.push_str(&text);
            if tail.contains("Validating ") {
                let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
                if connection_active(&state.phase) {
                    state.detail =
                        "Credentials saved. Checking provider and model readiness…".into();
                }
            }
            if tail.len() > 240 {
                let mut cut = tail.len() - 240;
                while !tail.is_char_boundary(cut) {
                    cut += 1;
                }
                tail.drain(..cut);
            }
            continue;
        }
        // Transition to `waiting_input` only while the process is still running:
        // output buffered at exit must not leave a stale prompt on screen.
        if alive.load(Ordering::Acquire) && stdin_prompt_seen(&format!("{tail}{text}")) {
            let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
            if state.phase == "connecting" {
                state.phase = "waiting_input".into();
            }
        }
        tail.push_str(&text);
        if tail.len() > 240 {
            let mut cut = tail.len() - 240;
            while cut < tail.len() && !tail.is_char_boundary(cut) {
                cut += 1;
            }
            tail.drain(..cut);
        }
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        let mut detail = format!("{}{}", state.detail, text);
        for secret in secrets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|s| !s.is_empty())
        {
            detail = detail.replace(secret, "[redacted]");
        }
        state.detail = crate::util::truncate_str(&detail, 8000).to_string();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn key_sign_in_closes_stdin_after_all_answers() {
        let (writer, mut reader) = tokio::io::duplex(128);
        let mut stdin = Some(writer);
        send_initial_input(&mut stdin, "region\nsecret\n", false)
            .await
            .unwrap();
        let mut received = String::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            reader.read_to_string(&mut received),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(received, "region\nsecret\n");
        assert!(stdin.is_none());
    }

    #[tokio::test]
    async fn browser_sign_in_keeps_stdin_for_follow_up_answers() {
        let (writer, mut reader) = tokio::io::duplex(128);
        let mut stdin = Some(writer);
        send_initial_input(&mut stdin, "", true).await.unwrap();
        stdin
            .as_mut()
            .unwrap()
            .write_all(b"callback\n")
            .await
            .unwrap();
        let mut received = [0; 9];
        reader.read_exact(&mut received).await.unwrap();
        assert_eq!(&received, b"callback\n");
    }

    #[tokio::test]
    async fn waiting_sign_in_accepts_input_and_blocks_replacement() {
        let mut connections = ProviderConnections::default();
        *connections.status.lock().unwrap() = ConnectionStatus {
            provider: "openai".into(),
            phase: "waiting_input".into(),
            detail: "Paste the full callback URL".into(),
        };
        let (sender, mut receiver) = mpsc::channel(1);
        connections.input = Some(sender);
        connections.send_input("callback-answer").await.unwrap();
        assert_eq!(receiver.recv().await.as_deref(), Some("callback-answer"));
        assert!(
            connections
                .start("tokenharbor", "api_key", "replacement".into(), None, "")
                .is_err()
        );
        assert!(connections.logout("openai", None).is_err());
    }

    #[tokio::test]
    async fn key_progress_exposes_validation_without_echoing_secrets() {
        let state = Arc::new(Mutex::new(ConnectionStatus {
            phase: "connecting".into(),
            ..ConnectionStatus::default()
        }));
        let output = b"Paste your API key: super-secret\nValidating Token Harbor login with live auth/runtime checks...";
        read_progress(
            &output[..],
            state.clone(),
            Arc::new(Mutex::new(vec!["super-secret".into()])),
            false,
            Arc::new(std::sync::atomic::AtomicBool::new(true)),
        )
        .await;
        let status = state.lock().unwrap();
        assert_eq!(status.phase, "connecting");
        assert_eq!(
            status.detail,
            "Credentials saved. Checking provider and model readiness…"
        );
        assert!(!status.detail.contains("super-secret"));
    }
    #[test]
    fn desktop_sign_in_rejects_unknown_providers_and_unsupported_methods() {
        assert!(provider_for_id("unknown;command").is_none());
        for provider in crate::provider_catalog::cli_login_providers() {
            assert!(login_arguments(provider, "unknown", None).is_err());
        }
    }
    #[test]
    fn complex_provider_configuration_precedes_the_secret() {
        let bedrock = provider_for_id("bedrock").unwrap();
        assert_eq!(
            initial_answers(bedrock, "api_key", "secret", None, "eu-west-1").unwrap(),
            "eu-west-1\nsecret\n"
        );
        let azure = provider_for_id("azure").unwrap();
        let input = initial_answers(
            azure,
            "api_key",
            "secret",
            Some("https://example.openai.azure.com"),
            "deployment",
        )
        .unwrap();
        assert!(input.ends_with("\ndeployment\n2\nsecret\n"));
        assert!(initial_answers(azure, "api_key", "secret", None, "deployment").is_err());
        assert!(initial_answers(bedrock, "api_key", "secret", None, "region\nanswer").is_err());
    }

    #[test]
    fn keyless_providers_connect_without_demanding_a_key() {
        // The free provider's profile declares that no API key is required,
        // so an empty key field must proceed (the CLI treats it as an
        // optional prompt), never fail with "Enter an API key".
        let free = provider_for_id("graphrouter").expect("free provider exists");
        assert!(!provider_requires_api_key(&free, "api_key"));
        assert_eq!(
            connect_gate(&free, "api_key", "", false),
            ConnectGate::Proceed
        );
        assert_eq!(
            connect_gate(&free, "api_key", "", true),
            ConnectGate::Proceed
        );
    }

    #[test]
    fn configured_providers_keep_their_key_when_the_field_is_blank() {
        let openai = provider_for_id("openai").expect("OpenAI login exists");
        assert!(provider_requires_api_key(&openai, "api_key"));
        // Not configured yet: a key really is required.
        assert_eq!(
            connect_gate(&openai, "api_key", "", false),
            ConnectGate::Reject("Enter an API key".to_string())
        );
        // Already configured: saving again with a blank field keeps the
        // stored credential instead of demanding it be typed again.
        assert_eq!(
            connect_gate(&openai, "api_key", "", true),
            ConnectGate::AlreadyConfigured
        );
        // A freshly typed key always proceeds to the sign-in flow.
        assert_eq!(
            connect_gate(&openai, "api_key", "sk-test", false),
            ConnectGate::Proceed
        );
        // Non-key methods never demand a key.
        assert_eq!(
            connect_gate(&openai, "oauth", "", false),
            ConnectGate::Proceed
        );
    }

    #[test]
    fn api_keys_use_the_cli_key_provider_without_a_secret_argument() {
        let provider = provider_for_id("openai").expect("OpenAI login exists");
        let args = login_arguments(provider, "api_key", None).unwrap();
        assert_eq!(args, ["--no-update", "--no-selfdev", "login", "openai-api"]);
        assert!(!args.iter().any(|arg| arg.contains("api-key")));
    }

    #[test]
    fn logout_clears_saved_antigravity_tokens_and_rejects_unknown_provider() {
        let _lock = crate::storage::lock_test_env();
        let temp = tempfile::TempDir::new().unwrap();
        let prev = std::env::var_os("ALPHACODE_HOME");
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

        let path = crate::alphacode_base::auth::antigravity::tokens_path().unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"access_token":"at","refresh_token":"rt","expires_at":9999999999999,"email":"user@example.com","project_id":"proj-1"}"#,
        )
        .unwrap();
        assert!(path.exists());

        let mut conns = ProviderConnections::default();
        assert!(conns.logout("unknown;provider", None).is_err());

        let res = conns.logout("antigravity", None).unwrap();
        assert_eq!(res["ok"], json!(true));
        assert_eq!(res["action"], json!("provider_logout"));
        assert!(!path.exists());

        if let Some(prev) = prev {
            crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev);
        } else {
            crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
        }
    }

    #[test]
    fn bedrock_connect_gate_respects_compiled_in_feature() {
        let bedrock = provider_for_id("bedrock").expect("Bedrock login exists");
        let gate = connect_gate(&bedrock, "api_key", "test-bedrock-key", false);
        if crate::provider::bedrock::BedrockProvider::is_compiled_in() {
            assert_eq!(gate, ConnectGate::Proceed);
        } else {
            assert_eq!(
                gate,
                ConnectGate::Reject(crate::provider::bedrock::NO_AWS_SDK_SUPPORT.to_string())
            );
        }
    }
}
