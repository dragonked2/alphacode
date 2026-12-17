pub mod account_store;
pub mod active_method;
pub mod antigravity;
pub mod azure;
pub mod claude;
pub mod codex;
mod commands;
pub mod copilot;
pub mod cursor;
pub mod doctor;
pub mod external;
pub mod gemini;
pub mod google;
pub(crate) mod google_oauth;
pub mod integration;
pub mod lifecycle;
pub mod login_diagnostics;
pub mod login_flows;
pub mod oauth;
pub mod orcarouter;
pub(crate) mod refresh_coordinator;
pub mod refresh_state;
mod status_types;
#[cfg(any(test, feature = "test-support"))]
pub mod test_sandbox;
pub mod token_cache;
pub mod validation;

pub(crate) use commands::command_exists;

pub use status_types::{
    AuthCredentialSource, AuthExpiryConfidence, AuthReadinessLevel, AuthRefreshSupport, AuthState,
    AuthStatus, AuthValidationMethod, OAuthAccountSnapshot, ProviderAuth, ProviderAuthAssessment,
};

pub use active_method::{ActiveCredential, ResolvedProviderAuth, resolve_dual_credential_auth};

use crate::provider_catalog::LoginProviderAuthStateKey;
use crate::provider_catalog::LoginProviderDescriptor;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, RwLock};
use std::time::Instant;

/// Cached auth status plus the `ALPHACODE_HOME` it was computed under.
///
/// Auth probes read credential files relative to `ALPHACODE_HOME`. Tests swap
/// `ALPHACODE_HOME` to per-test temp dirs, and a status computed under one home
/// must never be served for another (issue #361: parallel provider tests
/// intermittently observed another test's auth snapshot through this global
/// cache). In production the home never changes, so the key check is free.
type CachedAuthStatus = (AuthStatus, Instant, Option<std::ffi::OsString>);

static AUTH_STATUS_CACHE: std::sync::LazyLock<RwLock<Option<CachedAuthStatus>>> =
    std::sync::LazyLock::new(|| RwLock::new(None));
static AUTH_STATUS_FAST_CACHE: std::sync::LazyLock<RwLock<Option<CachedAuthStatus>>> =
    std::sync::LazyLock::new(|| RwLock::new(None));

fn auth_cache_home_key() -> Option<std::ffi::OsString> {
    std::env::var_os("ALPHACODE_HOME")
}

/// Publish a freshly probed status unless its inputs changed mid-probe.
///
/// A probe reads credential files over several milliseconds. If a login (or a
/// test fixture write) invalidates the cache while the probe is running, the
/// result describes the pre-invalidation state; publishing it would shadow the
/// new credentials for the whole TTL and report "not logged in" after a
/// successful login. The generation is re-checked while holding the cache's
/// write lock, and [`AuthStatus::invalidate_cached_status`] bumps the
/// generation *before* taking that lock, so a store either lands before the
/// invalidation's clear (and is cleared with it) or observes the bump and is
/// skipped. The home check rejects a probe whose file reads spanned an
/// `ALPHACODE_HOME` swap.
///
/// Returns whether the snapshot was published.
fn publish_auth_status_if_current(
    cache: &RwLock<Option<CachedAuthStatus>>,
    status: &AuthStatus,
    home_key: &Option<std::ffi::OsString>,
    generation: u64,
) -> bool {
    if let Ok(mut cache) = cache.write()
        && AUTH_STATUS_GENERATION.load(std::sync::atomic::Ordering::Acquire) == generation
        && auth_cache_home_key() == *home_key
    {
        *cache = Some((status.clone(), Instant::now(), home_key.clone()));
        true
    } else {
        false
    }
}

/// Full auth probe cache: 120s is long enough to avoid repeated file I/O
/// on every UI frame while still picking up credential changes within 2 min.
const AUTH_STATUS_CACHE_TTL_SECS: u64 = 120;
/// Fast (local-only) auth cache: 300s avoids the nonblocking background
/// refresh thread waking up too often; credential files rarely change mid-session.
const AUTH_STATUS_FAST_CACHE_TTL_SECS: u64 = 300;

/// Bumped whenever the cached auth status is invalidated.
///
/// Lets downstream caches (notably the TUI's prepared-header cache) key on
/// "have credentials changed" without re-running the expensive probes
/// themselves, so a credential change repaints immediately instead of waiting
/// out an unrelated TTL.
static AUTH_STATUS_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Current auth-status generation; see [`AUTH_STATUS_GENERATION`].
pub fn auth_status_generation() -> u64 {
    AUTH_STATUS_GENERATION.load(std::sync::atomic::Ordering::Relaxed)
}

/// Bump the auth generation without clearing the cached status.
///
/// Tests that only need to observe generation-driven invalidation use this so
/// they do not evict the process-global auth cache that sibling tests in the
/// same binary rely on.
pub fn bump_auth_status_generation_for_tests() {
    AUTH_STATUS_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Guards the background refresh spawned by
/// [`AuthStatus::check_fast_nonblocking`] so an expired snapshot triggers one
/// probe thread, not one per frame.
static AUTH_REFRESH_IN_FLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Per-process cache for command existence lookups.
/// CLI tools don't get installed/uninstalled while alphacode is running, so caching
/// indefinitely per process is correct and avoids repeated PATH scans.
static COMMAND_EXISTS_CACHE: std::sync::LazyLock<Mutex<HashMap<String, bool>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthProbeMode {
    Full,
    Fast,
}

pub fn browser_suppressed(cli_no_browser: bool) -> bool {
    suppress_browser(
        cli_no_browser,
        env_truthy("NO_BROWSER"),
        env_truthy("ALPHACODE_NO_BROWSER"),
        running_in_test_harness(),
        interactive_stdin(),
    )
}

/// Pure decision core for [`browser_suppressed`], so the rule is testable
/// without reaching for stdin or the environment.
///
/// The rule: a browser window opens **only** when a human explicitly started a
/// provider login at an attached terminal. Everything else — agent tool
/// invocations, batch scripts, scheduled recovery, CI, test binaries — runs the
/// same login commands but must never pop tabs; those processes get the printed
/// auth URL (and a QR code) instead.
fn suppress_browser(
    cli_no_browser: bool,
    no_browser_env: bool,
    alphacode_no_browser_env: bool,
    in_test_harness: bool,
    interactive_stdin: bool,
) -> bool {
    cli_no_browser
        || no_browser_env
        || alphacode_no_browser_env
        || in_test_harness
        || !interactive_stdin
}

/// True when the GUI desktop host launched this login process over a managed
/// bidirectional pipe (`ALPHACODE_GUI_BROWSER_LOGIN=1`).
pub fn gui_browser_login_active() -> bool {
    std::env::var("ALPHACODE_GUI_BROWSER_LOGIN").is_ok_and(|value| value.trim() == "1")
}

/// True when a human is attached to this process's stdin (either a terminal or
/// the GUI desktop host's bidirectional sign-in pipe).
///
/// The TUI runs in the attached terminal, so `/login` keeps its browser-open
/// behavior. An `alphacode login …` spawned by an agent tool or a script has
/// redirected stdin without `ALPHACODE_GUI_BROWSER_LOGIN=1` and is refused here —
/// browser windows must never open without an attached human behind them.
pub fn interactive_stdin() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal() || gui_browser_login_active()
}

/// True when the current process is a Rust test binary (`cargo test` /
/// `cargo nextest`). Test binaries always run from `target/**/deps/`, a
/// location no installed or self-dev alphacode binary ever runs from.
///
/// Used to keep tests from opening real browser windows (OAuth login pages,
/// files) on the developer's desktop: many login/onboarding flows are
/// exercised by TUI tests, and without this guard each test run could pop
/// multiple browser tabs. Set `ALPHACODE_ALLOW_BROWSER_IN_TESTS=1` to opt out
/// (e.g. for an intentionally interactive live test).
pub fn running_in_test_harness() -> bool {
    static IN_TEST_HARNESS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *IN_TEST_HARNESS.get_or_init(|| {
        if env_truthy("ALPHACODE_ALLOW_BROWSER_IN_TESTS") {
            return false;
        }
        std::env::current_exe()
            .ok()
            .map(|exe| {
                let path = exe.to_string_lossy().replace('\\', "/");
                path.contains("/target/") && path.contains("/deps/")
            })
            .unwrap_or(false)
    })
}

fn env_truthy(key: &str) -> bool {
    std::env::var(key)
        .ok()
        .map(|value| {
            let trimmed = value.trim();
            !trimmed.is_empty() && trimmed != "0" && !trimmed.eq_ignore_ascii_case("false")
        })
        .unwrap_or(false)
}

fn auth_timing_logging_enabled() -> bool {
    env_truthy("ALPHACODE_AUTH_TIMING")
}

fn openai_api_key_configured() -> bool {
    crate::provider_catalog::load_api_key_from_env_or_config("OPENAI_API_KEY", "openai.env")
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false)
}

fn auth_state_label(state: AuthState) -> &'static str {
    match state {
        AuthState::Available => "available",
        AuthState::Expired => "expired",
        AuthState::NotConfigured => "not_configured",
    }
}

fn bool_label(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

fn log_auth_status_snapshot(event: &str, status: &AuthStatus) {
    crate::logging::auth_event(
        event,
        "all",
        &[
            ("alphacode", auth_state_label(status.alphacode)),
            ("claude", auth_state_label(status.anthropic.state)),
            ("openai", auth_state_label(status.openai)),
            ("openrouter", auth_state_label(status.openrouter)),
            ("azure", auth_state_label(status.azure)),
            ("azure_api_auth", bool_label(status.azure_has_api_key)),
            ("azure_entra", bool_label(status.azure_uses_entra)),
            ("bedrock", auth_state_label(status.bedrock)),
            ("copilot", auth_state_label(status.copilot)),
            ("antigravity", auth_state_label(status.antigravity)),
            ("gemini", auth_state_label(status.gemini)),
            ("cursor", auth_state_label(status.cursor)),
            ("google", auth_state_label(status.google)),
        ],
    );
}

fn auth_readiness_for_provider(
    provider: LoginProviderDescriptor,
    state: AuthState,
    last_validation: Option<&crate::alphacode_base::auth::validation::ProviderValidationRecord>,
) -> AuthReadinessLevel {
    match state {
        AuthState::NotConfigured => AuthReadinessLevel::None,
        AuthState::Expired => AuthReadinessLevel::CredentialPresent,
        AuthState::Available => {
            if last_validation.and_then(|record| record.provider_smoke_ok) == Some(true) {
                return model_smoke_readiness_for_provider(provider);
            }

            available_provider_base_readiness(provider)
        }
    }
}

fn available_provider_base_readiness(provider: LoginProviderDescriptor) -> AuthReadinessLevel {
    match provider.target {
        crate::provider_catalog::LoginProviderTarget::Claude
        | crate::provider_catalog::LoginProviderTarget::OpenAi
        | crate::provider_catalog::LoginProviderTarget::Copilot
        | crate::provider_catalog::LoginProviderTarget::Gemini
        | crate::provider_catalog::LoginProviderTarget::Antigravity
        | crate::provider_catalog::LoginProviderTarget::Google
        | crate::provider_catalog::LoginProviderTarget::Muse => AuthReadinessLevel::Authenticated,
        _ => AuthReadinessLevel::CredentialPresent,
    }
}

fn model_smoke_readiness_for_provider(provider: LoginProviderDescriptor) -> AuthReadinessLevel {
    match provider.target {
        // Azure model names are deployment IDs. A successful smoke call proves the
        // resource, auth, and selected deployment all work together.
        crate::provider_catalog::LoginProviderTarget::Azure => AuthReadinessLevel::DeploymentValid,
        _ => AuthReadinessLevel::RequestValid,
    }
}

fn copilot_auth_state_from_credentials() -> (AuthState, bool) {
    if !copilot::has_copilot_credentials_fast() {
        return (AuthState::NotConfigured, false);
    }

    if copilot::validation_failure_blocks_auto_use() {
        (AuthState::Expired, false)
    } else {
        (AuthState::Available, true)
    }
}

impl AuthStatus {
    /// Check all authentication sources and return their status.
    /// Results are cached for 30 seconds to avoid expensive PATH scanning on every frame.
    pub fn check() -> Self {
        let home_key = auth_cache_home_key();
        if let Ok(cache) = AUTH_STATUS_CACHE.read()
            && let Some((ref status, ref when, ref cached_home)) = *cache
            && when.elapsed().as_secs() < AUTH_STATUS_CACHE_TTL_SECS
            && *cached_home == home_key
        {
            return status.clone();
        }

        let generation = AUTH_STATUS_GENERATION.load(std::sync::atomic::Ordering::Acquire);
        let status = Self::check_uncached();

        publish_auth_status_if_current(&AUTH_STATUS_CACHE, &status, &home_key, generation);
        publish_auth_status_if_current(&AUTH_STATUS_FAST_CACHE, &status, &home_key, generation);

        status
    }

    /// Fast auth snapshot for interactive UI surfaces like `/account`.
    ///
    /// Prefers a recent full probe, and otherwise falls back to a cheap
    /// local-files/env-only probe that avoids subprocesses such as
    /// `cursor-agent status` or `sqlite3` lookups. Do not reuse the full cache
    /// forever: external credential files may be deleted or replaced while the
    /// process is running.
    pub fn check_fast() -> Self {
        let home_key = auth_cache_home_key();
        if let Ok(cache) = AUTH_STATUS_CACHE.read()
            && let Some((ref status, ref when, ref cached_home)) = *cache
            && when.elapsed().as_secs() < AUTH_STATUS_CACHE_TTL_SECS
            && *cached_home == home_key
        {
            return status.clone();
        }

        if let Ok(cache) = AUTH_STATUS_FAST_CACHE.read()
            && let Some((ref status, ref when, ref cached_home)) = *cache
            && when.elapsed().as_secs() < AUTH_STATUS_FAST_CACHE_TTL_SECS
            && *cached_home == home_key
        {
            return status.clone();
        }

        let generation = AUTH_STATUS_GENERATION.load(std::sync::atomic::Ordering::Acquire);
        let status = Self::check_uncached_fast();
        publish_auth_status_if_current(&AUTH_STATUS_FAST_CACHE, &status, &home_key, generation);

        status
    }

    /// Non-blocking auth snapshot for per-frame render paths (the TUI header).
    ///
    /// [`Self::check_fast`] blocks on a cold probe (~20-30ms of credential-file
    /// reads on this hardware), and the TUI's prepared-header cache re-probes
    /// every TTL lapse - directly on the render thread, where it showed up as a
    /// periodic 40-55ms frame while typing. This variant never runs a probe on
    /// the caller's thread once a snapshot exists: it serves the freshest
    /// cached snapshot (even if expired) and refreshes the cache on a detached
    /// background thread, bumping the auth generation when the refreshed
    /// snapshot actually differs so signature-keyed caches repaint.
    ///
    /// The only blocking case is the very first call in a process with no
    /// cached snapshot at all, which matches the old behavior for frame one.
    /// Tests always take the blocking path: background refreshes racing
    /// per-test `ALPHACODE_HOME` swaps would poison the shared cache.
    pub fn check_fast_nonblocking() -> Self {
        if running_in_test_harness() {
            return Self::check_fast();
        }

        let home_key = auth_cache_home_key();
        if let Ok(cache) = AUTH_STATUS_CACHE.read()
            && let Some((ref status, ref when, ref cached_home)) = *cache
            && when.elapsed().as_secs() < AUTH_STATUS_CACHE_TTL_SECS
            && *cached_home == home_key
        {
            return status.clone();
        }

        let stale = AUTH_STATUS_FAST_CACHE
            .read()
            .ok()
            .and_then(|cache| cache.clone())
            .filter(|(_, _, cached_home)| *cached_home == home_key);

        let Some((status, when, _)) = stale else {
            // First probe of the process: nothing to serve yet.
            return Self::check_fast();
        };

        if when.elapsed().as_secs() >= AUTH_STATUS_FAST_CACHE_TTL_SECS
            && !AUTH_REFRESH_IN_FLIGHT.swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            let previous = status.clone();
            std::thread::Builder::new()
                .name("auth-refresh".into())
                .spawn(move || {
                    let generation =
                        AUTH_STATUS_GENERATION.load(std::sync::atomic::Ordering::Acquire);
                    let refreshed = Self::check_uncached_fast();
                    let changed = format!("{previous:?}") != format!("{refreshed:?}");
                    let published = publish_auth_status_if_current(
                        &AUTH_STATUS_FAST_CACHE,
                        &refreshed,
                        &home_key,
                        generation,
                    );
                    AUTH_REFRESH_IN_FLIGHT.store(false, std::sync::atomic::Ordering::Release);
                    if published && changed {
                        AUTH_STATUS_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Release);
                    }
                })
                .map(drop)
                .unwrap_or_else(|_| {
                    AUTH_REFRESH_IN_FLIGHT.store(false, std::sync::atomic::Ordering::Release)
                });
        }

        status
    }

    /// Returns true if at least one provider has usable credentials.
    pub fn has_any_available(&self) -> bool {
        self.anthropic.state == AuthState::Available
            || self.alphacode == AuthState::Available
            || self.openai == AuthState::Available
            || self.openrouter == AuthState::Available
            || self.azure == AuthState::Available
            || (self.bedrock == AuthState::Available
                && crate::provider::bedrock::BedrockProvider::is_compiled_in())
            || self.copilot == AuthState::Available
            || self.antigravity == AuthState::Available
            || self.gemini == AuthState::Available
            || self.cursor == AuthState::Available
            || self.muse == AuthState::Available
    }

    /// Emit a structured, non-secret snapshot of which providers currently have
    /// credentials configured. This is the single best line to ask a user to
    /// share when debugging "my model picker is empty / only OpenAI+Anthropic
    /// show / login silently failed" reports: it records, per provider, whether
    /// alphacode believes credentials are available/expired/missing without leaking
    /// any token or key material.
    ///
    /// `surface` describes where the snapshot was taken from (for example
    /// `model_picker`, `auth_changed`, `catalog_refresh`) so logs can be
    /// correlated with the user action that triggered them.
    pub fn log_snapshot(&self, surface: &str) {
        crate::logging::event_info(
            "auth_status_snapshot",
            vec![
                ("surface", surface.to_string()),
                ("any_available", self.has_any_available().to_string()),
                ("alphacode", self.alphacode.label().to_string()),
                ("anthropic", self.anthropic.state.label().to_string()),
                ("anthropic_oauth", self.anthropic.has_oauth.to_string()),
                ("anthropic_api", self.anthropic.has_api_key.to_string()),
                ("openai", self.openai.label().to_string()),
                ("openai_oauth", self.openai_has_oauth.to_string()),
                ("openai_api", self.openai_has_api_key.to_string()),
                ("openrouter", self.openrouter.label().to_string()),
                ("azure", self.azure.label().to_string()),
                ("azure_api", self.azure_has_api_key.to_string()),
                ("azure_entra", self.azure_uses_entra.to_string()),
                ("bedrock", self.bedrock.label().to_string()),
                ("copilot", self.copilot.label().to_string()),
                ("copilot_cred", self.copilot_has_api_token.to_string()),
                ("antigravity", self.antigravity.label().to_string()),
                ("gemini", self.gemini.label().to_string()),
                ("cursor", self.cursor.label().to_string()),
            ],
        );
    }

    pub fn has_any_untrusted_external_auth() -> bool {
        crate::alphacode_base::auth::codex::has_unconsented_legacy_credentials()
            || crate::alphacode_base::auth::claude::has_unconsented_external_auth().is_some()
            || crate::alphacode_base::auth::external::has_any_unconsented_external_auth()
            || crate::alphacode_base::auth::gemini::has_unconsented_cli_auth()
            || crate::alphacode_base::auth::copilot::has_unconsented_external_auth().is_some()
            || crate::alphacode_base::auth::cursor::has_unconsented_external_auth().is_some()
    }

    pub fn state_for_key(&self, key: LoginProviderAuthStateKey) -> AuthState {
        match key {
            LoginProviderAuthStateKey::ExternalImport => {
                if Self::has_any_untrusted_external_auth() {
                    AuthState::Available
                } else {
                    AuthState::NotConfigured
                }
            }
            LoginProviderAuthStateKey::Alphacode => self.alphacode,
            LoginProviderAuthStateKey::Anthropic => self.anthropic.state,
            LoginProviderAuthStateKey::OpenAi => self.openai,
            LoginProviderAuthStateKey::Azure => self.azure,
            LoginProviderAuthStateKey::Bedrock => self.bedrock,
            LoginProviderAuthStateKey::OpenRouterLike => self.openrouter,
            LoginProviderAuthStateKey::Copilot => self.copilot,
            LoginProviderAuthStateKey::Antigravity => self.antigravity,
            LoginProviderAuthStateKey::Gemini => self.gemini,
            LoginProviderAuthStateKey::Cursor => self.cursor,
            LoginProviderAuthStateKey::Google => self.google,
            LoginProviderAuthStateKey::Muse => self.muse,
        }
    }

    /// Clear the cached auth snapshots and bump the process-wide generation.
    ///
    /// Use this when a credential selection or the credential files change. The
    /// bump also invalidates generation-keyed downstream caches (the model-route
    /// memo and the TUI's prepared header), so the change repaints immediately
    /// instead of waiting out a TTL.
    ///
    /// The bump happens *before* the caches are cleared: a probe that started
    /// before this call must not publish its pre-invalidation snapshot after
    /// the clear (see `publish_auth_status_if_current`).
    pub fn invalidate_cached_status() {
        AUTH_STATUS_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Release);
        if let Ok(mut cache) = AUTH_STATUS_CACHE.write() {
            *cache = None;
        }
        if let Ok(mut cache) = AUTH_STATUS_FAST_CACHE.write() {
            *cache = None;
        }
    }

    /// Invalidate all auth-derived state after credentials actually change.
    pub fn invalidate_cache() {
        Self::invalidate_cached_status();
        crate::alphacode_base::auth::copilot::invalidate_github_token_cache();
        crate::provider::pricing::invalidate_auth_pricing_memos();
        crate::memory_rerank::clear_failure_backoff();
        crate::logging::auth_event("auth_status_cache_invalidated", "all", &[]);
    }

    fn check_uncached() -> Self {
        let (status, _) = build_auth_status_uncached(AuthProbeMode::Full);
        log_auth_status_snapshot("auth_status_check", &status);
        status
    }

    fn check_uncached_fast() -> Self {
        let total_start = Instant::now();
        let (status, timings) = build_auth_status_uncached(AuthProbeMode::Fast);

        let nonzero: Vec<String> = timings
            .iter()
            .filter(|(_, ms)| *ms > 0)
            .map(|(name, ms)| format!("{name}={ms}ms"))
            .collect();
        if auth_timing_logging_enabled() {
            crate::logging::info(&format!(
                "[TIMING] auth_check_fast: total={}ms, nonzero=[{}]",
                total_start.elapsed().as_millis(),
                nonzero.join(", ")
            ));
        }

        log_auth_status_snapshot("auth_status_check_fast", &status);
        status
    }
}

fn build_auth_status_uncached(mode: AuthProbeMode) -> (AuthStatus, Vec<(&'static str, u128)>) {
    let mut status = AuthStatus::default();
    let mut timings = Vec::new();

    record_auth_probe_step(&mut timings, "alphacode", || {
        probe_alphacode_status(&mut status)
    });
    record_auth_probe_step(&mut timings, "anthropic", || {
        probe_anthropic_status(&mut status)
    });
    record_auth_probe_step(&mut timings, "openrouter", || {
        probe_openrouter_status(&mut status)
    });
    record_auth_probe_step(&mut timings, "azure", || probe_azure_status(&mut status));
    record_auth_probe_step(&mut timings, "bedrock", || {
        probe_bedrock_status(&mut status)
    });
    record_auth_probe_step(&mut timings, "openai", || probe_openai_status(&mut status));
    record_auth_probe_step(&mut timings, "copilot", || {
        probe_copilot_status(&mut status)
    });
    record_auth_probe_step(&mut timings, "antigravity", || {
        status.antigravity =
            token_state(antigravity::load_tokens().map(|tokens| tokens.is_expired()))
    });
    record_auth_probe_step(&mut timings, "gemini", || {
        // An official Gemini Developer API key is a static credential with no
        // expiry handshake, so treat its presence as immediately Available and
        // fall back to OAuth token state otherwise.
        status.gemini = if gemini::has_api_key() {
            AuthState::Available
        } else {
            token_state(gemini::load_tokens().map(|tokens| tokens.is_expired()))
        }
    });
    record_auth_probe_step(&mut timings, "cursor", || {
        probe_cursor_status(&mut status, mode)
    });
    record_auth_probe_step(&mut timings, "google", || probe_google_status(&mut status));

    record_auth_probe_step(&mut timings, "muse", || {
        if crate::alphacode_muse::login::has_stored_session() {
            status.muse = AuthState::Available;
        }
    });

    (status, timings)
}

fn record_auth_probe_step(
    timings: &mut Vec<(&'static str, u128)>,
    name: &'static str,
    probe: impl FnOnce(),
) {
    let step_start = Instant::now();
    probe();
    timings.push((name, step_start.elapsed().as_millis()));
}

fn token_state(result: anyhow::Result<bool>) -> AuthState {
    match result {
        Ok(is_expired) => {
            if is_expired {
                AuthState::Expired
            } else {
                AuthState::Available
            }
        }
        Err(_) => AuthState::NotConfigured,
    }
}

fn probe_alphacode_status(status: &mut AuthStatus) {
    if crate::subscription_catalog::has_credentials() {
        status.alphacode = AuthState::Available;
    }
}

fn probe_anthropic_status(status: &mut AuthStatus) {
    let mut anthropic = ProviderAuth::default();

    if let Ok(creds) = claude::load_credentials() {
        let now_ms = chrono::Utc::now().timestamp_millis();
        anthropic.has_oauth = true;
        if creds.expires_at > now_ms {
            anthropic.state = AuthState::Available;
        } else {
            anthropic.state = AuthState::Expired;
        }
        // Record the OAuth credential's own state before the API key below can
        // mask an expired (or absent) OAuth login in the combined `state`.
        anthropic.oauth_state = anthropic.state;
    }

    // API key overrides expired OAuth.
    if crate::provider::anthropic::has_anthropic_api_key() {
        anthropic.has_api_key = true;
        anthropic.state = AuthState::Available;
    }

    status.anthropic = anthropic;
}

fn probe_openrouter_status(status: &mut AuthStatus) {
    if crate::provider::openrouter::has_credentials() {
        status.openrouter = AuthState::Available;
    }
}

fn probe_azure_status(status: &mut AuthStatus) {
    status.azure_has_api_key = crate::alphacode_base::auth::azure::has_api_key();
    status.azure_uses_entra = crate::alphacode_base::auth::azure::uses_entra_id();
    if crate::alphacode_base::auth::azure::has_configuration() {
        status.azure = AuthState::Available;
    }
}

fn probe_bedrock_status(status: &mut AuthStatus) {
    if crate::provider::bedrock::BedrockProvider::has_credentials() {
        status.bedrock = AuthState::Available;
    }
}

fn probe_openai_status(status: &mut AuthStatus) {
    if let Ok(creds) = codex::load_credentials() {
        if !creds.refresh_token.is_empty() {
            status.openai_has_oauth = true;
            if let Some(expires_at) = creds.expires_at {
                let now_ms = chrono::Utc::now().timestamp_millis();
                if expires_at > now_ms {
                    status.openai = AuthState::Available;
                } else {
                    status.openai = AuthState::Expired;
                }
            } else {
                // No expiry info, assume available.
                status.openai = AuthState::Available;
            }
            // Record the OAuth credential's own state before the API key below
            // can mask an expired (or absent) OAuth login in the combined state.
            status.openai_oauth_state = status.openai;
        } else if !creds.access_token.is_empty() {
            status.openai_has_api_key = true;
            status.openai = AuthState::Available;
        }
    }

    // Fall back to env/config API key, or combine with OAuth.
    if openai_api_key_configured() {
        status.openai_has_api_key = true;
        status.openai = AuthState::Available;
    }
}

fn probe_copilot_status(status: &mut AuthStatus) {
    // If auth-test recently proved that the local Copilot OAuth token cannot
    // be exchanged, keep it visible as expired for diagnostics but do not let
    // startup/default-provider selection treat it as a usable API token.
    let (copilot_state, copilot_has_api_token) = copilot_auth_state_from_credentials();
    status.copilot = copilot_state;
    status.copilot_has_api_token = copilot_has_api_token;
}

fn probe_cursor_status(status: &mut AuthStatus, mode: AuthProbeMode) {
    match mode {
        AuthProbeMode::Full => {
            let cursor_has_api_key = cursor::has_cursor_api_key();
            let cursor_has_native_auth = cursor::has_cursor_native_auth();
            let cursor_has_cli_auth =
                !cursor_has_native_auth && cursor::has_authenticated_cli_session();
            status.cursor = if cursor_has_native_auth || cursor_has_cli_auth {
                AuthState::Available
            } else if cursor_has_api_key {
                AuthState::Expired
            } else {
                AuthState::NotConfigured
            };
        }
        AuthProbeMode::Fast => {
            // Avoid the vscdb/sqlite and CLI probes in fast UI paths.
            let cursor_has_api_key = cursor::has_cursor_api_key();
            let cursor_has_file_or_env_auth = cursor::load_access_token_from_env_or_file().is_ok();
            status.cursor = if cursor_has_file_or_env_auth || cursor_has_api_key {
                AuthState::Available
            } else {
                AuthState::NotConfigured
            };
        }
    }
}

fn probe_google_status(status: &mut AuthStatus) {
    match google::load_tokens() {
        Ok(tokens) => {
            if tokens.is_expired() {
                status.google = AuthState::Expired;
            } else {
                status.google = AuthState::Available;
            }
            status.google_can_send = tokens.tier.can_send();
        }
        Err(_) => {
            status.google = AuthState::NotConfigured;
        }
    }
}

/// Sign out a configured provider or a specific saved multi-account label.
pub fn logout_login_provider(
    provider: crate::provider_catalog::LoginProviderDescriptor,
    account_label: Option<&str>,
) -> anyhow::Result<String> {
    use crate::provider_catalog::{
        LoginProviderTarget, OPENAI_COMPAT_LOCAL_ENABLED_ENV, resolve_openai_compatible_profile,
        save_env_value_to_env_file,
    };

    let target_label = account_label
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let message = match provider.target {
        LoginProviderTarget::Alphacode => {
            crate::subscription_catalog::clear_account_credentials()?;
            for env_key in [
                crate::subscription_catalog::ALPHACODE_API_BASE_ENV,
                crate::subscription_catalog::ALPHACODE_ACCOUNT_ID_ENV,
                crate::subscription_catalog::ALPHACODE_ACCOUNT_EMAIL_ENV,
                crate::subscription_catalog::ALPHACODE_TIER_ENV,
            ] {
                let _ = save_env_value_to_env_file(
                    env_key,
                    crate::subscription_catalog::ALPHACODE_ENV_FILE,
                    None,
                );
            }
            "Logged out of AlphaCode.".to_string()
        }
        LoginProviderTarget::Claude => {
            if let Some(label) = target_label {
                claude::remove_account(label)?;
                format!("Logged out of Anthropic account `{label}`.")
            } else {
                let removed = claude::clear_accounts()?;
                format!("Logged out of {removed} Anthropic account(s).")
            }
        }
        LoginProviderTarget::ClaudeApiKey => {
            save_env_value_to_env_file("ANTHROPIC_API_KEY", "anthropic.env", None)?;
            "Logged out of Anthropic API key.".to_string()
        }
        LoginProviderTarget::AgentRouterAnthropic => {
            save_env_value_to_env_file("AGENTROUTER_API_KEY", "agentrouter.env", None)?;
            crate::alphacode_core::env::remove_var("ANTHROPIC_BASE_URL");
            "Logged out of AgentRouter (Anthropic) API key.".to_string()
        }
        LoginProviderTarget::OpenAi => {
            if let Some(label) = target_label {
                codex::remove_account(label)?;
                format!("Logged out of OpenAI account `{label}`.")
            } else {
                let removed = codex::clear_accounts()?;
                format!("Logged out of {removed} OpenAI account(s).")
            }
        }
        LoginProviderTarget::OpenAiApiKey => {
            save_env_value_to_env_file("OPENAI_API_KEY", "openai.env", None)?;
            "Logged out of OpenAI API key.".to_string()
        }
        LoginProviderTarget::OpenRouter => {
            save_env_value_to_env_file("OPENROUTER_API_KEY", "openrouter.env", None)?;
            "Logged out of OpenRouter API key.".to_string()
        }
        LoginProviderTarget::Bedrock => {
            save_env_value_to_env_file(
                crate::provider::bedrock::API_KEY_ENV,
                crate::provider::bedrock::ENV_FILE,
                None,
            )?;
            save_env_value_to_env_file(
                crate::provider::bedrock::PROFILE_ENV,
                crate::provider::bedrock::ENV_FILE,
                None,
            )?;
            save_env_value_to_env_file(
                crate::provider::bedrock::REGION_ENV,
                crate::provider::bedrock::ENV_FILE,
                None,
            )?;
            "Logged out of AWS Bedrock.".to_string()
        }
        LoginProviderTarget::Azure => {
            save_env_value_to_env_file(azure::API_KEY_ENV, azure::ENV_FILE, None)?;
            save_env_value_to_env_file(azure::USE_ENTRA_ENV, azure::ENV_FILE, None)?;
            "Logged out of Azure OpenAI API key / Entra configuration.".to_string()
        }
        LoginProviderTarget::OpenAiCompatible(profile) => {
            let resolved = resolve_openai_compatible_profile(profile);
            save_env_value_to_env_file(&resolved.api_key_env, &resolved.env_file, None)?;
            save_env_value_to_env_file(OPENAI_COMPAT_LOCAL_ENABLED_ENV, &resolved.env_file, None)?;
            if resolved.id == orcarouter::PROFILE_ID {
                orcarouter::clear_needs_reauth();
            }
            format!("Logged out of {} API key.", resolved.display_name)
        }
        LoginProviderTarget::OrcaRouterOAuth => {
            orcarouter::clear_key()?;
            orcarouter::clear_needs_reauth();
            "Logged out of OrcaRouter. The minted key was removed locally; revoke it on the server at https://www.orcarouter.ai/console/authorized-apps.".to_string()
        }
        LoginProviderTarget::Cursor => {
            cursor::clear_api_key()?;
            "Logged out of Cursor.".to_string()
        }
        LoginProviderTarget::Antigravity => {
            antigravity::clear_tokens()?;
            if antigravity::has_cached_auth() {
                "Cleared AlphaCode's Antigravity token. An external Antigravity desktop session is still active on this machine.".to_string()
            } else {
                "Logged out of Antigravity.".to_string()
            }
        }
        LoginProviderTarget::Gemini => {
            gemini::clear_tokens()?;
            "Logged out of Gemini.".to_string()
        }
        LoginProviderTarget::Google => {
            google::clear_tokens()?;
            "Logged out of Google / Gmail.".to_string()
        }
        LoginProviderTarget::Copilot => {
            copilot::clear_tokens()?;
            "Logged out of GitHub Copilot.".to_string()
        }
        LoginProviderTarget::Muse => {
            crate::alphacode_muse::auth::clear()?;
            "Removed the local Muse.ai session.".to_string()
        }
        LoginProviderTarget::AutoImport => "Auto-import is not a sign-in session.".to_string(),
    };

    AuthStatus::invalidate_cached_status();
    Ok(message)
}

#[path = "assessment.rs"]
mod assessment;
pub use assessment::account_summary_for_provider;
pub use assessment::connected_oauth_accounts;
