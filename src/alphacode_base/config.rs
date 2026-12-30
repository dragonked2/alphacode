//! Configuration file support for alphacode
//!
//! Config is loaded from `~/.alphacode/config.toml` (or `$ALPHACODE_HOME/config.toml`)
//! Environment variables override config file settings.

pub use crate::alphacode_config_types::{
    AgentsConfig, AlphaCloudConfig, AmbientConfig, AuthConfig, AutoJudgeConfig, AutoReviewConfig,
    CompactionConfig, CompactionMode, CrossProviderFailoverMode, DiagramDisplayMode,
    DiagramPanePosition, DiffDisplayMode, DisplayConfig, FeatureConfig, GatewayConfig, HooksConfig,
    InfoWidgetPosition, KeybindingsConfig, LatexRenderingMode, LaunchHotkeyEntry,
    LaunchHotkeysConfig, MarkdownSpacingMode, NamedProviderAuth, NamedProviderConfig,
    NamedProviderModelConfig, NamedProviderType, NativeScrollbarConfig, NotificationsConfig,
    OverscrollStatusMode, PowerConfig, ProviderConfig, ReasoningDisplayMode, SafetyConfig,
    SessionPickerResumeAction, SponsorsConfig, SwarmSpawnMode, SwarmStripLayout, TerminalConfig,
    UpdateChannel, WebSearchConfig, WebSearchEngine,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::{LazyLock, RwLock};
use std::time::{Duration, Instant, SystemTime};

const CONFIG_CACHE_CHECK_INTERVAL: Duration = if cfg!(test) {
    Duration::ZERO
} else {
    Duration::from_millis(500)
};

const CONFIG_ENV_KEYS: &[&str] = &[
    "HOME",
    "ALPHACODE_ACP_PROFILE",
    "ALPHACODE_ACP_TOOL_PROFILE",
    "ALPHACODE_ACTIVE_SESSIONS_MANAGER",
    "ALPHACODE_EXTERNAL_SESSIONS",
    "ALPHACODE_AMBIENT_ENABLED",
    "ALPHACODE_AMBIENT_MAX_INTERVAL",
    "ALPHACODE_AMBIENT_MIN_INTERVAL",
    "ALPHACODE_AMBIENT_MODEL",
    "ALPHACODE_AMBIENT_PROACTIVE",
    "ALPHACODE_AMBIENT_PROVIDER",
    "ALPHACODE_AMBIENT_VISIBLE",
    "ALPHACODE_ANIMATION_FPS",
    "ALPHACODE_AUTO_POKE",
    "ALPHACODE_AUTOJUDGE_ENABLED",
    "ALPHACODE_AUTOJUDGE_MODEL",
    "ALPHACODE_AUTOREVIEW_ENABLED",
    "ALPHACODE_AUTOREVIEW_MODEL",
    "ALPHACODE_AUTO_SERVER_RELOAD",
    "ALPHACODE_BING_API_KEY",
    "ALPHACODE_BING_API_KEY_ENV",
    "ALPHACODE_BING_MARKET",
    "ALPHACODE_CENTERED_TOGGLE_KEY",
    "ALPHACODE_CHAT_NATIVE_SCROLLBAR",
    "ALPHACODE_COMPACT_NOTIFICATIONS",
    "ALPHACODE_COPY_BADGE_ALT_LABEL",
    "ALPHACODE_COPY_SELECTION_TOGGLE_KEY",
    "ALPHACODE_COPILOT_PREMIUM",
    "ALPHACODE_CROSS_PROVIDER_FAILOVER",
    "ALPHACODE_DEBUG_SOCKET",
    "ALPHACODE_DEFAULT_REASONING_DISPLAY",
    "ALPHACODE_DICTATION_COMMAND",
    "ALPHACODE_DICTATION_KEY",
    "ALPHACODE_DICTATION_MODE",
    "ALPHACODE_DICTATION_TIMEOUT_SECS",
    "ALPHACODE_DIFF_LINE_WRAP",
    "ALPHACODE_DIFF_MODE",
    "ALPHACODE_DIFF_MODE_CYCLE_KEY",
    "ALPHACODE_DIAGRAM_PANE_TOGGLE_KEY",
    "ALPHACODE_DISABLE_BASE_TOOLS",
    "ALPHACODE_DISABLED_ANIMATIONS",
    "ALPHACODE_DISABLED_TOOLS",
    "ALPHACODE_DISCORD_BOT_TOKEN",
    "ALPHACODE_DISCORD_BOT_USER_ID",
    "ALPHACODE_DISCORD_CHANNEL_ID",
    "ALPHACODE_DISCORD_REPLY_ENABLED",
    "ALPHACODE_DISPLAY_CENTERED",
    "ALPHACODE_EFFORT_DECREASE_KEY",
    "ALPHACODE_EFFORT_INCREASE_KEY",
    "ALPHACODE_EMAIL_REPLY_ENABLED",
    "ALPHACODE_EMAIL_TO",
    "ALPHACODE_FOCUS_HOOK",
    "ALPHACODE_GATEWAY_BIND_ADDR",
    "ALPHACODE_GATEWAY_ENABLED",
    "ALPHACODE_GATEWAY_PORT",
    "ALPHACODE_HOME",
    "ALPHACODE_HOOK_PRE_TOOL",
    "ALPHACODE_HOOK_PRE_TOOL_TIMEOUT_MS",
    "ALPHACODE_HOOK_POST_TOOL",
    "ALPHACODE_HOOK_SESSION_END",
    "ALPHACODE_HOOK_SESSION_START",
    "ALPHACODE_HOOK_TURN_END",
    "ALPHACODE_HOOK_TURN_START",
    "ALPHACODE_IDLE_ANIMATION",
    "ALPHACODE_IMAP_HOST",
    "ALPHACODE_INFO_WIDGET_TOGGLE_KEY",
    "ALPHACODE_JADE_RELAY_API_BASE",
    "ALPHACODE_JADE_RELAY_ENABLED",
    "ALPHACODE_JADE_RELAY_LAUNCH_ENABLED",
    "ALPHACODE_JADE_RELAY_LAUNCH_WORKING_DIR",
    "ALPHACODE_JADE_RELAY_REPLY_ENABLED",
    "ALPHACODE_JADE_RELAY_SESSION_ID",
    "ALPHACODE_JADE_RELAY_TOKEN",
    "ALPHACODE_JADE_RELAY_TOKEN_ID",
    "ALPHACODE_JADE_RELAY_USER_ID",
    "ALPHACODE_KV_CACHE_MISS_NOTICES",
    "ALPHACODE_LATEX_RENDERING",
    "ALPHACODE_MARKDOWN_SPACING",
    "ALPHACODE_MEMORY_EMBEDDING_BACKEND",
    "ALPHACODE_MEMORY_EMBEDDING_BASE_URL",
    "ALPHACODE_MEMORY_EMBEDDING_DIM",
    "ALPHACODE_MEMORY_EMBEDDING_MODEL",
    "ALPHACODE_MEMORY_ENABLED",
    "ALPHACODE_ENABLE_MERMAID",
    "ALPHACODE_MEMORY_MODEL",
    "ALPHACODE_MEMORY_SIDECAR_ENABLED",
    "ALPHACODE_PERSIST_MEMORY_INJECTIONS",
    "ALPHACODE_MESSAGE_TIMESTAMPS",
    "ALPHACODE_MODEL",
    "ALPHACODE_MODEL_SWITCH_KEY",
    "ALPHACODE_MODEL_SWITCH_PREV_KEY",
    "ALPHACODE_MOUSE_CAPTURE",
    "ALPHACODE_NEW_TERMINAL_KEY",
    "ALPHACODE_NO_EMOJI",
    "ALPHACODE_NTFY_SERVER",
    "ALPHACODE_NTFY_TOPIC",
    "ALPHACODE_OPENAI_NATIVE_COMPACTION_MODE",
    "ALPHACODE_OPENAI_NATIVE_COMPACTION_THRESHOLD_TOKENS",
    "ALPHACODE_OPENAI_REASONING_EFFORT",
    "ALPHACODE_OPENAI_SERVICE_TIER",
    "ALPHACODE_OPENAI_TRANSPORT",
    "ALPHACODE_ANTHROPIC_REASONING_EFFORT",
    "ALPHACODE_PRESERVE_REASONING_CONTEXT",
    "ALPHACODE_PERFORMANCE",
    "ALPHACODE_PIN_IMAGES",
    "ALPHACODE_PIN_TODOS",
    "ALPHACODE_PREVENT_SLEEP_WHILE_STREAMING",
    "ALPHACODE_PROVIDER",
    "ALPHACODE_PROMPT_ENTRY_ANIMATION",
    "ALPHACODE_QUEUE_MODE",
    "ALPHACODE_REASONING_DISPLAY",
    "ALPHACODE_REDRAW_FPS",
    "ALPHACODE_REDUCED_MOTION",
    "ALPHACODE_SAME_PROVIDER_ACCOUNT_FAILOVER",
    "ALPHACODE_SCROLL_BOOKMARK_KEY",
    "ALPHACODE_SCROLL_DOWN_FALLBACK_KEY",
    "ALPHACODE_SCROLL_DOWN_KEY",
    "ALPHACODE_SCROLL_PAGE_DOWN_KEY",
    "ALPHACODE_SCROLL_PAGE_UP_KEY",
    "ALPHACODE_SCROLL_PROMPT_DOWN_KEY",
    "ALPHACODE_SCROLL_PROMPT_UP_KEY",
    "ALPHACODE_SCROLL_UP_FALLBACK_KEY",
    "ALPHACODE_SCROLL_UP_KEY",
    "ALPHACODE_SEARXNG_URL",
    "ALPHACODE_SHOW_ALPHAGREP_OUTPUT",
    "ALPHACODE_SHOW_DIFFS",
    "ALPHACODE_SHOW_THINKING",
    "ALPHACODE_SIDE_PANEL_TOGGLE_KEY",
    "ALPHACODE_SIDE_PANEL_NATIVE_SCROLLBAR",
    "ALPHACODE_SMTP_PASSWORD",
    "ALPHACODE_SPAWN_HOOK",
    "ALPHACODE_STREAM_IDLE_TIMEOUT_SECS",
    "ALPHACODE_SWARM_ENABLED",
    "ALPHACODE_SWARM_MODEL",
    "ALPHACODE_SWARM_MAX_CONCURRENT_AGENTS",
    "ALPHACODE_SWARM_SPAWN_MODE",
    "ALPHACODE_SWARM_STRIP_LAYOUT",
    "ALPHACODE_TELEGRAM_BOT_TOKEN",
    "ALPHACODE_TELEGRAM_CHAT_ID",
    "ALPHACODE_TELEGRAM_REPLY_ENABLED",
    "ALPHACODE_TOOL_CALL_DETAILS",
    "ALPHACODE_PERMISSION_MODE",
    "ALPHACODE_TOOL_PROFILE",
    "ALPHACODE_TOOLS",
    "ALPHACODE_TRUSTED_EXTERNAL_AUTH_SOURCES",
    "ALPHACODE_TYPING_SCROLL_LOCK_TOGGLE_KEY",
    "ALPHACODE_UPDATE_CHANNEL",
    "ALPHACODE_WEBSEARCH_ENGINE",
    "ALPHACODE_WEBSEARCH_FALLBACK_ENGINES",
    "ALPHACODE_WORKSPACE_DOWN_KEY",
    "ALPHACODE_WORKSPACE_LEFT_KEY",
    "ALPHACODE_WORKSPACE_RIGHT_KEY",
    "ALPHACODE_WORKSPACE_UP_KEY",
    "XDG_CONFIG_HOME",
];

#[derive(Debug, Clone)]
struct ConfigCacheFingerprint {
    path: Option<PathBuf>,
    modified: Option<SystemTime>,
    len: Option<u64>,
    /// Present listed env vars, in `CONFIG_ENV_KEYS` order. Kept for the
    /// reload-reason description; comparison goes through `env_hash`.
    env: Vec<(&'static str, String)>,
    env_hash: u64,
}

/// Equality is the cheap hash compare: path/metadata plus the env hash.
/// The stored env pairs are only walked when a reload actually happens and
/// the reason is described. (A 64-bit hash collision would need to also
/// coincide with unchanged file metadata to skip a reload; the file side
/// already fingerprints by mtime+len rather than content.)
impl PartialEq for ConfigCacheFingerprint {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
            && self.modified == other.modified
            && self.len == other.len
            && self.env_hash == other.env_hash
    }
}

impl Eq for ConfigCacheFingerprint {}

impl ConfigCacheFingerprint {
    fn current() -> Self {
        let path = Config::path();
        let metadata = path.as_ref().and_then(|path| std::fs::metadata(path).ok());
        let (env, env_hash) = config_env_fingerprint();
        Self {
            path,
            modified: metadata
                .as_ref()
                .and_then(|metadata| metadata.modified().ok()),
            len: metadata.as_ref().map(std::fs::Metadata::len),
            env,
            env_hash,
        }
    }
}

struct ConfigCache {
    config: &'static Config,
    fingerprint: ConfigCacheFingerprint,
    last_checked: Instant,
    force_reload: bool,
    /// Bumped by every `invalidate_config_cache`. A reload that started
    /// before an invalidation must not clear that invalidation when it
    /// swaps its (older) result in.
    force_generation: u64,
}

/// Serializes would-be reloaders against each other without blocking
/// readers: the TOML load happens under this lock but outside the cache
/// `RwLock`, so `config()` readers keep getting the previous config
/// instead of queueing behind a parse.
static CONFIG_RELOAD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

static CONFIG_CACHE: LazyLock<RwLock<ConfigCache>> = LazyLock::new(|| {
    let config = leak_config(Config::load());
    // Fingerprint after the load: applying env overrides may set env vars
    // (e.g. copilot_premium -> ALPHACODE_COPILOT_PREMIUM), and fingerprinting
    // first would guarantee a spurious full reload on the next check.
    let fingerprint = ConfigCacheFingerprint::current();
    // Seed the global context-limit cache from named provider configs on first
    // load so every codepath (TUI info widget, compaction budget, model
    // switching) sees user-configured `context_window` values from the start.
    // Read from the loaded config directly to avoid recursing into config(),
    // which would deadlock on the still-initializing CONFIG_CACHE.
    populate_context_limits_from_config_ref(config);
    RwLock::new(ConfigCache {
        config,
        fingerprint,
        last_checked: Instant::now(),
        force_reload: false,
        force_generation: 0,
    })
});

fn leak_config(config: Config) -> &'static Config {
    Box::leak(Box::new(config))
}

/// Seed the global context-limit cache from a config reference directly.
///
/// Used during CONFIG_CACHE initialization (where calling config() would
/// deadlock) and shares its logic with
/// `crate::provider::populate_context_limits_from_config`.
fn populate_context_limits_from_config_ref(cfg: &Config) {
    crate::provider::populate_context_limits_from_config_value(cfg);
}

/// Get the global config instance.
///
/// The returned reference is backed by a reloadable process cache. Calls check
/// the config file path/metadata and relevant environment overrides on a short
/// throttle, not every frame. When those inputs change, the next checked call
/// reloads config.toml and invalidates dependent auth/model caches. Older
/// references remain valid for the duration of any in-flight operation.
pub fn config() -> &'static Config {
    let now = Instant::now();
    if let Ok(cache) = CONFIG_CACHE.read()
        && !cache.force_reload
        && now.duration_since(cache.last_checked) < CONFIG_CACHE_CHECK_INTERVAL
    {
        return cache.config;
    }
    reload_config_if_changed()
}

/// Try to become the reloader without queueing. A poisoned lock still
/// counts as acquired (the guarded state is `()`, nothing to corrupt).
fn try_acquire_reload_lock(lock: &std::sync::Mutex<()>) -> Option<std::sync::MutexGuard<'_, ()>> {
    match lock.try_lock() {
        Ok(guard) => Some(guard),
        Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

/// Whether a caller that lost the reload-lock race may serve the stale
/// cached config instead of queueing. A routine expiry check may, while
/// the winner's claimed check slot is still recent: the winner is
/// already fingerprinting/reloading and will swap in fresh config for
/// the next call, and the stale copy is no older than the check
/// interval already tolerates. An explicit invalidation may not: the
/// caller asked for a reload and must observe it, so it queues. The
/// age bound also keeps a wedged reloader from serving stale forever;
/// with a zero check interval (tests) it never serves stale.
fn serve_stale_on_reload_contention(
    force_reload: bool,
    last_checked_age: Duration,
    check_interval: Duration,
) -> bool {
    !force_reload && last_checked_age < check_interval.saturating_mul(8)
}

/// The slow path of [`config`]: fingerprint, and reload if inputs changed.
///
/// Locking shape: `CONFIG_RELOAD_LOCK` serializes reloaders; the cache
/// `RwLock` is only held for the brief check and swap. Fingerprinting
/// (stat + ~179 env lookups) and `Config::load()` (file read + TOML parse
/// and env overrides) run outside the cache lock. Post-expiry callers do
/// not queue behind the fingerprint: the first caller claims the check
/// (bumping `last_checked` before fingerprinting, so fast-path readers
/// keep serving the previous config) and any other routine caller that
/// loses the `try_lock` race serves stale immediately instead of
/// forming a convoy behind the env fingerprint. Only an explicit
/// invalidation queues, because its caller must observe the reload.
fn reload_config_if_changed() -> &'static Config {
    let _reload_guard = match try_acquire_reload_lock(&CONFIG_RELOAD_LOCK) {
        Some(guard) => guard,
        None => {
            let (stale, force_reload, last_checked) = {
                let cache = CONFIG_CACHE
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                (cache.config, cache.force_reload, cache.last_checked)
            };
            if serve_stale_on_reload_contention(
                force_reload,
                Instant::now().duration_since(last_checked),
                CONFIG_CACHE_CHECK_INTERVAL,
            ) {
                return stale;
            }
            CONFIG_RELOAD_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        }
    };

    // Another reloader may have just finished while we waited.
    {
        let cache = CONFIG_CACHE
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !cache.force_reload
            && Instant::now().duration_since(cache.last_checked) < CONFIG_CACHE_CHECK_INTERVAL
        {
            return cache.config;
        }
    }

    let checked_at = Instant::now();
    // Claim this check slot before fingerprinting: fast-path readers
    // arriving during the ~179-env fingerprint see a fresh
    // `last_checked` and serve the previous config instead of piling
    // into the slow path. A forced reload still runs below
    // (`force_reload` bypasses the interval on the fast path), and if
    // the fingerprint finds a change the swap updates `last_checked`
    // again, so claiming early only ever delays the *next* routine
    // check by the fingerprint's own duration.
    {
        let mut cache = CONFIG_CACHE
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.last_checked = checked_at;
    }
    let fingerprint = ConfigCacheFingerprint::current();

    let (forced, force_generation, previous_fingerprint) = {
        let mut cache = CONFIG_CACHE
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !cache.force_reload && cache.fingerprint == fingerprint {
            cache.last_checked = checked_at;
            return cache.config;
        }
        (
            cache.force_reload,
            cache.force_generation,
            cache.fingerprint.clone(),
        )
    };

    let reload_reason = describe_config_reload(forced, &previous_fingerprint, &fingerprint);
    let loaded = leak_config(Config::load());
    // Loading applies env overrides that can themselves set env vars
    // (e.g. copilot_premium propagates config -> ALPHACODE_COPILOT_PREMIUM).
    // Re-fingerprint after the load so those self-inflicted env changes
    // don't trigger a guaranteed second reload on the next check.
    let fingerprint = ConfigCacheFingerprint::current();

    let config = {
        let mut cache = CONFIG_CACHE
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.config = loaded;
        cache.fingerprint = fingerprint;
        cache.last_checked = checked_at;
        // Only clear the force flag this reload actually satisfied. An
        // invalidation that landed mid-load stays pending for the next
        // call, exactly as it did when it queued behind the write lock.
        if cache.force_generation == force_generation {
            cache.force_reload = false;
        }
        cache.config
    };

    // Release the reload lock before notifying: listeners (and the
    // context-limit re-seed below) may call `config()` themselves, and if
    // the load outlasted the check interval that call would otherwise
    // deadlock trying to become the next reloader.
    drop(_reload_guard);

    crate::logging::info(&format!("CONFIG_RELOAD {}", reload_reason));
    // A config reload can change config-derived system prompt sections
    // (feature toggles, sponsors, ...), which legitimately invalidates the
    // KV cache prefix of warm sessions. Document it so a subsequent
    // harness-attributed cache miss is surfaced with this cause instead of
    // as an unexplained prompt mutation.
    crate::cache_invalidation::record("config reload", &reload_reason);
    notify_config_reloaded();
    // Re-seed the global context-limit cache so user edits to named
    // provider `context_window` values take effect without a restart.
    crate::provider::populate_context_limits_from_config();

    config
}

fn describe_config_reload(
    forced: bool,
    previous: &ConfigCacheFingerprint,
    next: &ConfigCacheFingerprint,
) -> String {
    let mut parts = Vec::new();
    if forced {
        parts.push("forced=true".to_string());
    }
    if previous.path != next.path {
        parts.push(format!(
            "path={:?}->{:?}",
            previous.path.as_ref().map(|p| p.display().to_string()),
            next.path.as_ref().map(|p| p.display().to_string())
        ));
    }
    if previous.modified != next.modified {
        parts.push("modified_changed=true".to_string());
    }
    if previous.len != next.len {
        parts.push(format!("len={:?}->{:?}", previous.len, next.len));
    }
    let env_changes = describe_env_changes(&previous.env, &next.env);
    if !env_changes.is_empty() {
        parts.push(format!("env=[{}]", env_changes.join(", ")));
    }
    if parts.is_empty() {
        "unchanged".to_string()
    } else {
        parts.join(" ")
    }
}

fn describe_env_changes(
    previous: &[(&'static str, String)],
    next: &[(&'static str, String)],
) -> Vec<String> {
    let previous_map: BTreeMap<&str, &str> = previous
        .iter()
        .map(|(key, value)| (*key, value.as_str()))
        .collect();
    let next_map: BTreeMap<&str, &str> = next
        .iter()
        .map(|(key, value)| (*key, value.as_str()))
        .collect();
    let keys: BTreeSet<&str> = previous_map
        .keys()
        .chain(next_map.keys())
        .copied()
        .collect();

    keys.into_iter()
        .filter_map(|key| match (previous_map.get(key), next_map.get(key)) {
            (Some(previous), Some(next)) if previous != next => Some(format!(
                "{}:changed({}->{})",
                key,
                env_value_fingerprint(previous),
                env_value_fingerprint(next)
            )),
            (None, Some(next)) => Some(format!("{}:added({})", key, env_value_fingerprint(next))),
            (Some(previous), None) => Some(format!(
                "{}:removed({})",
                key,
                env_value_fingerprint(previous)
            )),
            _ => None,
        })
        .collect()
}

fn env_value_fingerprint(value: &str) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    format!("len:{} hash:{:016x}", value.len(), hasher.finish())
}

/// Fingerprint the listed env vars by direct lookup.
///
/// The previous shape walked the whole environment with `vars_os()`,
/// allocating a lossy `String` for every key and value in the process and
/// linear-searching the ~150-entry key list for each, then sorting — on
/// every 500 ms cache check, under the write lock. Direct `var_os` lookups
/// allocate only for listed keys that are actually present (usually a
/// handful), need no sort (list order is fixed), and fold into a hash so
/// the unchanged case compares in O(1).
fn config_env_fingerprint() -> (Vec<(&'static str, String)>, u64) {
    config_env_fingerprint_with(|key| std::env::var_os(key))
}

/// [`config_env_fingerprint`] with the lookup injected for tests, so they
/// never mutate the process environment.
fn config_env_fingerprint_with(
    lookup: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> (Vec<(&'static str, String)>, u64) {
    let mut values = Vec::new();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for key in CONFIG_ENV_KEYS {
        if let Some(value) = lookup(key) {
            let value = value.to_string_lossy().into_owned();
            key.hash(&mut hasher);
            value.hash(&mut hasher);
            values.push((*key, value));
        }
    }
    // Hash the count too, so a present-but-empty value can never alias an
    // absent key through hasher state alone.
    values.len().hash(&mut hasher);
    (values, hasher.finish())
}

/// Force the config cache to load immediately, ignoring the throttle.
///
/// Called from a background thread at process startup so the first config
/// read (file I/O + TOML parse + env overrides) overlaps with other
/// initialization work rather than blocking the critical path.
pub fn prewarm_config_cache() {
    let _ = config();
}

pub fn invalidate_config_cache() {
    let mut cache = CONFIG_CACHE
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.force_reload = true;
    cache.force_generation = cache.force_generation.wrapping_add(1);
    drop(cache);
    notify_config_reloaded();
}

fn notify_config_reloaded() {
    CONFIG_RELOAD_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    for listener in CONFIG_RELOAD_LISTENERS
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
    {
        listener();
    }
}

/// Monotonic counter bumped every time the config cache reloads.
///
/// Callers that snapshot config-derived state (e.g. the TUI's parsed
/// keybindings) can poll this cheaply and re-derive their snapshot when the
/// generation changes, giving instant hot-reload of config edits without a
/// restart.
static CONFIG_RELOAD_GENERATION: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Current config reload generation. Increments after every cache reload.
pub fn config_reload_generation() -> u64 {
    CONFIG_RELOAD_GENERATION.load(std::sync::atomic::Ordering::Relaxed)
}

/// Listeners invoked after the config cache reloads.
///
/// Config is a foundational module, so instead of reaching up into higher-level
/// subsystems (auth cache, event bus) on reload, those subsystems register a
/// reaction here at startup. This keeps config free of upward dependencies and
/// breaks the config -> auth / config -> bus cycle edges.
/// Type of a config reload listener callback.
type ConfigReloadListener = fn();

static CONFIG_RELOAD_LISTENERS: LazyLock<RwLock<Vec<ConfigReloadListener>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

/// Register a callback to run after the config cache reloads.
///
/// Callbacks must be cheap and non-blocking; they run on whichever thread
/// triggers the reload. Intended to be called once per subsystem during
/// process startup.
pub fn on_config_reloaded(listener: fn()) {
    CONFIG_RELOAD_LISTENERS
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(listener);
}

/// Main configuration struct
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Config {
    /// Global AlphaCloud free-route availability policy.
    #[serde(skip_serializing_if = "crate::alphacode_config_types::alphacloud_config_is_default")]
    pub alphacloud: AlphaCloudConfig,

    /// Keybinding configuration
    pub keybindings: KeybindingsConfig,

    /// External dictation / speech-to-text integration
    pub dictation: DictationConfig,

    /// Display/UI configuration
    pub display: DisplayConfig,

    /// Feature toggles
    pub features: FeatureConfig,

    /// Web search tool configuration
    pub websearch: WebSearchConfig,

    /// Built-in tool exposure configuration
    pub tools: ToolConfig,

    /// Agent Client Protocol adapter configuration
    pub acp: AcpConfig,

    /// Permission mode / tool-call gating configuration
    pub permissions: PermissionsConfig,

    /// Auth trust / consent configuration
    pub auth: AuthConfig,

    /// Provider configuration
    pub provider: ProviderConfig,

    /// Named provider profiles, keyed by profile name.
    ///
    /// Example:
    /// [providers.my-gateway]
    /// type = "openai-compatible"
    /// base_url = "https://llm.example.com/v1"
    /// api_key_env = "MY_GATEWAY_API_KEY"
    pub providers: BTreeMap<String, NamedProviderConfig>,

    /// Agent-specific model defaults
    pub agents: AgentsConfig,

    /// Per-agent / per-role model preferences: `[models]` table mapping
    /// a role (`build`, `plan`, `explore`, `swarm`, `compaction`,
    /// `title`, `review`, `default`) or a custom agent name to a model
    /// id. Consumed at agent/subagent spawn; see
    /// `alphacode_platform::agent_models`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, String>,

    /// Terminal window/pane spawning configuration
    pub terminal: TerminalConfig,

    /// Lifecycle hooks (external commands at turn/session/tool boundaries)
    pub hooks: HooksConfig,

    /// Ambient mode configuration
    pub ambient: AmbientConfig,

    /// Safety / notification configuration
    pub safety: SafetyConfig,

    /// Desktop notifications for interactive sessions (e.g. turn completion)
    pub notifications: NotificationsConfig,

    /// WebSocket gateway configuration (for iOS/web clients)
    pub gateway: GatewayConfig,

    /// Compaction configuration
    pub compaction: CompactionConfig,

    /// Power-management configuration (prevent sleep while streaming)
    pub power: PowerConfig,

    /// Auto-review configuration
    pub autoreview: AutoReviewConfig,

    /// Auto-judge configuration
    pub autojudge: AutoJudgeConfig,

    /// Partner discovery configuration. Skipped when it matches the shipped
    /// default so saving config never bakes today's default into the file (see
    /// [`sponsors_is_default`]).
    #[serde(skip_serializing_if = "sponsors_is_default")]
    pub sponsors: SponsorsConfig,

    /// Global "launch a new alphacode" hotkeys (macOS). Baked once by auto-import.
    pub launch_hotkeys: LaunchHotkeysConfig,
}

/// Agent Client Protocol adapter configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AcpConfig {
    /// Client compatibility profile: "standard" (default), "extended", or "full".
    pub profile: String,
    /// Tool profile to request when `alphacode acp` starts a daemon itself.
    pub tool_profile: String,
}

impl Default for AcpConfig {
    fn default() -> Self {
        Self {
            profile: "standard".to_string(),
            tool_profile: "acp".to_string(),
        }
    }
}

/// Permission modes: how much the agent may do without asking.
///
/// `mode` is one of `plan` (read-only; edits/shell ask first), `build`
/// (full access, the default), `ask` (confirm mutating/external calls),
/// or `auto` (full access, never prompt). Enforcement lives in tool
/// dispatch; see `crate::extensibility`. An unrecognized mode fails
/// closed to `plan` at enforcement time rather than widening access.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PermissionsConfig {
    pub mode: String,
    /// Allow reading `.env` secrets files (denied by default in every mode).
    pub allow_env_read: bool,
    /// External-directory gate: "ask", "allow", or "" (follow the mode:
    /// ask in plan/ask, allow in build/auto).
    pub external_directory: String,
}

impl PermissionsConfig {
    /// Resolve to the enforcement policy. Unknown mode strings fail
    /// closed to `plan`.
    pub fn policy(&self) -> crate::extensibility::PermissionPolicy {
        crate::extensibility::PermissionPolicy {
            mode: crate::extensibility::PermissionMode::parse(&self.mode)
                .unwrap_or(crate::extensibility::PermissionMode::Plan),
            allow_env_read: self.allow_env_read,
            external_directory_ask: match self
                .external_directory
                .trim()
                .to_ascii_lowercase()
                .as_str()
            {
                "ask" | "deny" => Some(true),
                "allow" => Some(false),
                _ => None,
            },
            // CI-workflow edits ask in every mode unless the operator
            // explicitly opts out for this process.
            allow_ci_edits: matches!(
                std::env::var("ALPHACODE_ALLOW_CI_EDITS")
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase()
                    .as_str(),
                "1" | "true" | "yes"
            ),
        }
    }
}

/// Controls which tools are sent to the model.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ToolConfig {
    /// Tool profile: "full" (default), "acp", "minimal"/"lite", or "none".
    pub profile: String,
    /// Explicit allow-list. When set, only these tools are exposed.
    /// Use "*" or "all" to expose all tools without an allow-list.
    pub enabled: Vec<String>,
    /// Tools to remove after applying profile/enabled.
    pub disabled: Vec<String>,
    /// Disable all built-in tools unless `enabled` is provided.
    pub disable_base_tools: bool,
    /// How many tool *definitions* to advertise to the model each request.
    ///
    /// `"progressive"` (default) advertises the core + standard surface and
    /// promotes specialized tools on demand, cutting the static prompt prefix
    /// dramatically without removing any capability. `"legacy"` advertises every
    /// enabled tool on every request (the pre-disclosure behaviour).
    pub disclosure: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolSelection {
    pub allowed_tools: Option<HashSet<String>>,
    pub disabled_tools: HashSet<String>,
}

impl ToolConfig {
    pub fn selection(&self) -> ToolSelection {
        let mut allowed_tools = self.base_allowed_tools();
        let disabled_tools: HashSet<String> = self
            .disabled
            .iter()
            .map(|name| normalize_tool_name(name))
            .filter(|name| !name.is_empty())
            .collect();

        if let Some(allowed) = allowed_tools.as_mut() {
            for name in &disabled_tools {
                allowed.remove(name);
            }
        }

        ToolSelection {
            allowed_tools,
            disabled_tools,
        }
    }

    pub fn allowed_tools(&self) -> Option<HashSet<String>> {
        self.selection().allowed_tools
    }

    pub fn apply_to_allowed_set(&self, allowed: &mut HashSet<String>) {
        let selection = self.selection();
        if let Some(global_allowed) = selection.allowed_tools {
            allowed.retain(|name| global_allowed.contains(name));
        }
        for disabled in selection.disabled_tools {
            allowed.remove(&disabled);
        }
    }

    fn base_allowed_tools(&self) -> Option<HashSet<String>> {
        let (explicit, enables_all_tools) = self.normalized_enabled_tools();

        let profile = self.profile.trim().to_ascii_lowercase();
        if enables_all_tools {
            None
        } else if !explicit.is_empty() {
            Some(explicit)
        } else if self.disable_base_tools || matches!(profile.as_str(), "none" | "off" | "disabled")
        {
            Some(HashSet::new())
        } else if matches!(profile.as_str(), "acp") {
            Some(
                [
                    "bash",
                    "read",
                    "write",
                    "edit",
                    "multiedit",
                    "apply_patch",
                    "patch",
                    "alphagrep",
                    "code_nav",
                    "ls",
                    "batch",
                ]
                .into_iter()
                .map(|name| name.to_string())
                .collect(),
            )
        } else if matches!(profile.as_str(), "minimal" | "lite" | "small") {
            Some(
                [
                    "bash",
                    "read",
                    "write",
                    "edit",
                    "multiedit",
                    "apply_patch",
                    "patch",
                    "alphagrep",
                    "code_nav",
                    "ls",
                ]
                .into_iter()
                .map(|name| name.to_string())
                .collect(),
            )
        } else if profile.is_empty() || profile == "full" {
            None
        } else {
            // Fail closed: an unrecognized profile (typo in config/env)
            // must never silently widen to the unrestricted toolset.
            Some(HashSet::new())
        }
    }

    /// Validate the configured tool profile. Returns an error naming the
    /// valid values when the profile is unrecognized.
    pub fn validate_profile(&self) -> Result<(), String> {
        let profile = self.profile.trim().to_ascii_lowercase();
        if matches!(
            profile.as_str(),
            "" | "full" | "acp" | "minimal" | "lite" | "small" | "none" | "off" | "disabled"
        ) {
            Ok(())
        } else {
            Err(format!(
                "unknown tool profile `{}` (valid: full, acp, minimal, lite, small, none, off, disabled); refusing to widen to the unrestricted toolset",
                self.profile.trim()
            ))
        }
    }

    fn normalized_enabled_tools(&self) -> (HashSet<String>, bool) {
        let mut enabled = HashSet::new();
        let mut enables_all_tools = false;

        for name in &self.enabled {
            let normalized = normalize_tool_name(name);
            if normalized.is_empty() {
                continue;
            }
            if normalized == "*" || normalized.eq_ignore_ascii_case("all") {
                enables_all_tools = true;
            } else {
                enabled.insert(normalized);
            }
        }

        (enabled, enables_all_tools)
    }
}

fn normalize_tool_name(name: &str) -> String {
    let trimmed = name.trim().trim_matches('"');
    crate::alphacode_tool_types::resolve_tool_name(trimmed).to_string()
}

/// External dictation / speech-to-text integration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DictationConfig {
    /// Shell command to run. Must print the transcript to stdout.
    pub command: String,
    /// How to apply the resulting transcript.
    pub mode: crate::protocol::TranscriptMode,
    /// Optional in-app hotkey to trigger dictation.
    pub key: String,
    /// Maximum time to wait for the command to finish (0 = no timeout).
    pub timeout_secs: u64,
}

impl Default for DictationConfig {
    fn default() -> Self {
        Self {
            command: String::new(),
            mode: crate::protocol::TranscriptMode::Send,
            key: "off".to_string(),
            timeout_secs: 90,
        }
    }
}

mod config_file;
mod default_file;
mod display_summary;
mod env_overrides;

/// Whether integration discovery settings carry no information beyond the shipped
/// default, so `[sponsors]` can be left out of written config files.
///
/// Discovery originally shipped opt-in with `enabled = false`, and because
/// config saves serialize the whole struct, any save during that window froze
/// the old default into the user's file and permanently disabled discovery even
/// after the default flipped. Omitting default sections prevents a repeat.
fn sponsors_is_default(sponsors: &SponsorsConfig) -> bool {
    sponsors.enabled && is_default_discovery_endpoint(&sponsors.endpoint)
}

/// The discovery endpoint AlphaCode ships as its default today.
const DEFAULT_DISCOVERY_ENDPOINT: &str = "https://api.alphacode.sh/v1/discovery";

/// The discovery endpoint earlier builds shipped as their default, on the
/// legacy discovery host. It only ever entered a user's config file by being
/// frozen there by a whole-struct save (see [`sponsors_is_default`]), never by
/// deliberate user choice, so at load it migrates to
/// [`DEFAULT_DISCOVERY_ENDPOINT`] (see
/// `Config::migrate_legacy_discovery_endpoint` in `config_file`). It stays
/// listed in [`is_default_discovery_endpoint`] so a not-yet-migrated file
/// still serializes as a default section.
const LEGACY_DISCOVERY_ENDPOINT: &str = "https://api.solosystems.dev/v1/discovery";

/// Endpoints that only ever came from a shipped default, never a user choice.
fn is_default_discovery_endpoint(endpoint: &str) -> bool {
    let endpoint = endpoint.trim_end_matches('/');
    endpoint == DEFAULT_DISCOVERY_ENDPOINT || endpoint == LEGACY_DISCOVERY_ENDPOINT
}

#[cfg(test)]
mod fingerprint_tests {
    use super::*;

    fn fingerprint_of(pairs: &[(&str, &str)]) -> (Vec<(&'static str, String)>, u64) {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        config_env_fingerprint_with(|key| {
            owned
                .iter()
                .find(|(candidate, _)| candidate == key)
                .map(|(_, value)| std::ffi::OsString::from(value))
        })
    }

    #[test]
    fn env_fingerprint_collects_only_listed_keys_in_list_order() {
        let (values, _) = fingerprint_of(&[
            ("ALPHACODE_MODEL", "m"),
            ("UNLISTED_KEY_XYZ", "ignored"),
            ("HOME", "/home/example"),
        ]);
        // HOME precedes ALPHACODE_MODEL in CONFIG_ENV_KEYS regardless of the
        // order the environment happens to present them in.
        assert_eq!(
            values,
            vec![
                ("HOME", "/home/example".to_string()),
                ("ALPHACODE_MODEL", "m".to_string()),
            ]
        );
    }

    #[test]
    fn env_fingerprint_hash_tracks_add_change_remove_and_empty() {
        let (_, absent) = fingerprint_of(&[]);
        let (_, empty) = fingerprint_of(&[("ALPHACODE_MODEL", "")]);
        let (_, one) = fingerprint_of(&[("ALPHACODE_MODEL", "one")]);
        let (_, two) = fingerprint_of(&[("ALPHACODE_MODEL", "two")]);
        let (_, one_again) = fingerprint_of(&[("ALPHACODE_MODEL", "one")]);
        assert_ne!(absent, empty, "present-but-empty must differ from absent");
        assert_ne!(one, two, "value change must change the hash");
        assert_eq!(one, one_again, "same inputs must hash identically");
    }

    #[test]
    fn reload_lock_contention_serves_stale_only_for_routine_checks() {
        let lock = std::sync::Mutex::new(());
        let held = try_acquire_reload_lock(&lock).expect("first caller becomes reloader");
        assert!(
            try_acquire_reload_lock(&lock).is_none(),
            "second caller must not queue behind the fingerprint"
        );
        drop(held);
        assert!(try_acquire_reload_lock(&lock).is_some());

        let interval = Duration::from_millis(500);
        // Routine expiry, winner's check slot claimed just now: stale.
        assert!(serve_stale_on_reload_contention(
            false,
            Duration::from_millis(10),
            interval
        ));
        // Explicit invalidation: caller must observe the reload.
        assert!(!serve_stale_on_reload_contention(
            true,
            Duration::from_millis(10),
            interval
        ));
        // Wedged reloader / zero interval: queue rather than serve
        // arbitrarily old config.
        assert!(!serve_stale_on_reload_contention(
            false,
            Duration::from_secs(60),
            interval
        ));
        assert!(!serve_stale_on_reload_contention(
            false,
            Duration::ZERO,
            Duration::ZERO
        ));
    }

    #[test]
    fn env_key_list_has_no_duplicates() {
        // A duplicated key would be looked up (and hashed) twice per check.
        let mut seen = HashSet::new();
        for key in CONFIG_ENV_KEYS {
            assert!(seen.insert(key), "duplicate CONFIG_ENV_KEYS entry: {key}");
        }
    }

    #[test]
    fn describe_env_changes_names_added_changed_and_removed_keys() {
        let (previous, _) =
            fingerprint_of(&[("ALPHACODE_MODEL", "one"), ("ALPHACODE_PROVIDER", "p")]);
        let (next, _) = fingerprint_of(&[("ALPHACODE_MODEL", "two"), ("HOME", "/h")]);
        let changes = describe_env_changes(&previous, &next);
        assert_eq!(changes.len(), 3, "{changes:?}");
        assert!(
            changes
                .iter()
                .any(|c| c.starts_with("ALPHACODE_MODEL:changed(")),
            "{changes:?}"
        );
        assert!(
            changes
                .iter()
                .any(|c| c.starts_with("ALPHACODE_PROVIDER:removed(")),
            "{changes:?}"
        );
        assert!(
            changes.iter().any(|c| c.starts_with("HOME:added(")),
            "{changes:?}"
        );
        // Values themselves never leak into the description, only len+hash.
        assert!(
            !changes
                .iter()
                .any(|c| c.contains("one") || c.contains("two")),
            "{changes:?}"
        );
    }
}

#[cfg(test)]
mod tool_profile_tests {
    use super::ToolConfig;

    fn config(profile: &str) -> ToolConfig {
        ToolConfig {
            profile: profile.to_string(),
            ..ToolConfig::default()
        }
    }

    #[test]
    fn unknown_profile_fails_closed_not_unrestricted() {
        // Regression: `--tool-profile minmal` used to yield the full toolset.
        let selection = config("minmal").selection();
        assert_eq!(
            selection.allowed_tools,
            Some(std::collections::HashSet::new()),
            "unknown profile must expose no tools, not all of them"
        );
        assert!(config("minmal").validate_profile().is_err());
    }

    #[test]
    fn known_profiles_still_work() {
        for profile in [
            "", "full", "FULL", "acp", "minimal", "lite", "small", "none", "off", "disabled",
        ] {
            assert!(config(profile).validate_profile().is_ok(), "{profile}");
        }
        assert!(config("full").selection().allowed_tools.is_none());
        assert!(config("").selection().allowed_tools.is_none());
        let minimal = config("minimal").selection().allowed_tools.unwrap();
        assert!(minimal.contains("bash") && !minimal.contains("browser"));
        // code_nav is a core coding tool and rides both restricted
        // profiles; the hunt-network tools deliberately do not —
        // a minimal/ACP surface must not widen into target probing.
        for profile in ["acp", "minimal"] {
            let allowed = config(profile).selection().allowed_tools.unwrap();
            assert!(allowed.contains("code_nav"), "{profile}");
            for hunt in ["har", "ws", "graphql", "oob"] {
                assert!(!allowed.contains(hunt), "{profile} must not expose {hunt}");
            }
        }
        assert_eq!(
            config("none").selection().allowed_tools,
            Some(std::collections::HashSet::new())
        );
    }
}
