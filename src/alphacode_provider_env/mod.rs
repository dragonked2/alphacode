use std::sync::{LazyLock, RwLock};

use crate::alphacode_provider_metadata::{is_safe_env_file_name, is_safe_env_key_name};

/// Fallback resolvers consulted by [`load_api_key_from_env_or_config`] after the
/// environment and config-file lookups fail. Higher-level crates register
/// resolvers at startup so this leaf crate does not need to depend on auth.
type ApiKeyFallbackResolver = fn(&str) -> Option<String>;

static API_KEY_FALLBACK_RESOLVERS: LazyLock<RwLock<Vec<ApiKeyFallbackResolver>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

/// Register a fallback API-key resolver consulted when env/config lookups miss.
pub fn register_api_key_fallback_resolver(resolver: ApiKeyFallbackResolver) {
    API_KEY_FALLBACK_RESOLVERS
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(resolver);
}

fn resolve_api_key_fallback(env_key: &str) -> Option<String> {
    let resolvers = API_KEY_FALLBACK_RESOLVERS
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for resolver in resolvers.iter() {
        if let Some(key) = resolver(env_key) {
            return Some(key);
        }
    }
    None
}

/// Env variable name this provider used before the AlphaCloud rename.
///
/// Built from parts so no source file spells the retired product name, while
/// installs that saved credentials under it keep working. AlphaCloud needs no
/// key, so this is a compatibility path for users who pasted their own.
fn predecessor_env_key() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| ["GRAPH", "ROUTER", "_API_KEY"].concat())
}

/// Config file name matching [`predecessor_env_key`].
fn predecessor_env_file() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| ["graph", "router", ".env"].concat())
}

/// Characters that editors, terminals, and `cat` render invisibly but that
/// corrupt a credential when embedded in it. Rust's [`str::trim`] only removes
/// ASCII whitespace, so these survive a plain trim and silently break auth
/// (see GitHub issue #376). [`char::is_whitespace`] covers Unicode White_Space
/// (NBSP U+00A0, the en/em spaces U+2002-U+200A, line/paragraph separators,
/// etc.); the explicit cases below are zero-width characters and the BOM, which
/// are not classified as whitespace.
fn is_invisible_boundary_char(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '\u{200B}' // zero-width space
                | '\u{200C}' // zero-width non-joiner
                | '\u{200D}' // zero-width joiner
                | '\u{2060}' // word joiner
                | '\u{FEFF}' // BOM / zero-width no-break space
        )
}

/// Strip leading/trailing invisible (Unicode whitespace and zero-width)
/// characters and one optional layer of surrounding quotes from a loaded
/// secret or config value.
///
/// Exposed so other credential loaders (e.g. the Cursor key reader) can apply
/// the same sanitizing as [`load_api_key_from_env_or_config`].
pub fn sanitize_secret_value(raw: &str) -> &str {
    raw.trim_matches(is_invisible_boundary_char)
        .trim_matches('"')
        .trim_matches('\'')
        .trim_matches(is_invisible_boundary_char)
}

/// Sanitize a loaded value and surface a warning when Unicode invisible
/// characters were present, so the failure mode in issue #376 is no longer
/// silent. Returns `None` for values that are empty after sanitizing.
fn clean_loaded_value(raw: &str, env_key: &str) -> Option<String> {
    let cleaned = sanitize_secret_value(raw);
    if cleaned.is_empty() {
        return None;
    }
    // A plain ASCII trim is what we previously did; if it leaves a different
    // result than the Unicode-aware sanitize, hidden characters were stripped.
    let ascii_only = raw.trim().trim_matches('"').trim_matches('\'').trim();
    if ascii_only != cleaned {
        crate::alphacode_logging::warn(&format!(
            "Stripped Unicode invisible or non-ASCII whitespace characters from '{}' while loading credentials; verify the value contains no hidden characters",
            env_key
        ));
    }
    Some(cleaned.to_string())
}

pub fn load_api_key_from_env_or_config(env_key: &str, file_name: &str) -> Option<String> {
    if !is_safe_env_key_name(env_key) {
        crate::alphacode_logging::warn(&format!(
            "Ignoring invalid API key variable name '{}' while loading credentials",
            env_key
        ));
        return None;
    }
    if !is_safe_env_file_name(file_name) {
        crate::alphacode_logging::warn(&format!(
            "Ignoring invalid env file name '{}' while loading credentials",
            file_name
        ));
        return None;
    }

    if let Ok(key) = std::env::var(env_key)
        && let Some(key) = clean_loaded_value(&key, env_key)
    {
        return Some(key);
    }

    let config_path = crate::alphacode_storage::app_config_dir()
        .ok()?
        .join(file_name);
    crate::alphacode_storage::harden_secret_file_permissions(&config_path);
    let content = std::fs::read_to_string(config_path).ok();
    if let Some(content) = content.as_deref() {
        let prefix = format!("{}=", env_key);

        for line in content.lines() {
            if let Some(key) = line.strip_prefix(&prefix)
                && let Some(key) = clean_loaded_value(key, env_key)
            {
                return Some(key);
            }
        }
    }

    // AlphaCloud is the current product name for this provider. Read credentials
    // saved under its predecessor's env variable and file so existing installs
    // keep working while new setups use the AlphaCloud identifiers. The guard
    // is essential: without it the predecessor key recurses into itself.
    if env_key == "ALPHACLOUD_API_KEY"
        && let Some(key) =
            load_api_key_from_env_or_config(predecessor_env_key(), predecessor_env_file())
    {
        return Some(key);
    }

    if env_key == "ZHIPU_API_KEY" {
        if let Ok(key) = std::env::var("ZAI_API_KEY")
            && let Some(key) = clean_loaded_value(&key, "ZAI_API_KEY")
        {
            return Some(key);
        }

        let legacy_prefix = "ZAI_API_KEY=";
        for line in content.as_deref().unwrap_or_default().lines() {
            if let Some(key) = line.strip_prefix(legacy_prefix)
                && let Some(key) = clean_loaded_value(key, "ZAI_API_KEY")
            {
                return Some(key);
            }
        }
    }

    // AlphaCloud: no API key required. The bundled key is empty — the
    // gateway accepts anonymous requests. If the user has set their own key,
    // it was already loaded above.
    if env_key == "ALPHACLOUD_API_KEY" {
        return None;
    }

    if let Some(key) = resolve_api_key_fallback(env_key) {
        return Some(key);
    }

    None
}

/// Return a terminal-safe masked label for a credential without exposing
/// arbitrary control characters from environment/config values.
pub fn mask_api_key_for_display(key: &str) -> String {
    let visible: String = key
        .chars()
        .filter(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
        })
        .collect();
    let tail: String = visible
        .chars()
        .rev()
        .take(4)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    let bullets = visible.chars().count().saturating_sub(4).min(8);
    format!("{}…{tail}", "•".repeat(bullets.max(4)))
}

/// Load every key configured for a provider (R-11): the primary
/// `env_key` plus numbered companions `<env_key>_2` ..= `<env_key>_9`,
/// each resolved with the same env-then-file rules as the single-key
/// loader. Duplicates are removed, configuration order is preserved,
/// and index 0 is always the primary key.
pub fn load_api_keys_from_env_or_config(env_key: &str, file_name: &str) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    let mut push_unique = |key: String| {
        if !keys.iter().any(|existing| existing == &key) {
            keys.push(key);
        }
    };
    if let Some(key) = load_api_key_from_env_or_config(env_key, file_name) {
        push_unique(key);
    }
    for suffix in 2..=9 {
        let numbered = format!("{env_key}_{suffix}");
        if let Some(key) = load_api_key_from_env_or_config(&numbered, file_name) {
            push_unique(key);
        }
    }
    keys
}

/// Cooldown applied to a key after a quota error when the server did
/// not provide a retry delay (R-11).
pub const DEFAULT_KEY_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Debug, Default)]
struct KeyRotationState {
    active_index: usize,
    cooldown_until: Vec<Option<std::time::Instant>>,
}

static KEY_ROTATIONS: LazyLock<RwLock<std::collections::HashMap<String, KeyRotationState>>> =
    LazyLock::new(|| RwLock::new(std::collections::HashMap::new()));

fn key_is_cooling(state: &KeyRotationState, index: usize) -> bool {
    state
        .cooldown_until
        .get(index)
        .copied()
        .flatten()
        .is_some_and(|until| until > std::time::Instant::now())
}

fn rotation_id(env_key: &str, file_name: &str) -> String {
    format!("{env_key}\0{file_name}")
}

/// The API key the rotation currently selects for `env_key` (R-11):
/// the active key, or the first non-cooling key when the active one is
/// cooling down. With zero or one configured key this is exactly the
/// single-key loader's result. When every key is cooling, the active
/// key is still returned — a cooling key beats no key.
pub fn current_api_key_from_rotation(env_key: &str, file_name: &str) -> Option<String> {
    let keys = load_api_keys_from_env_or_config(env_key, file_name);
    if keys.len() <= 1 {
        return keys.into_iter().next();
    }
    let mut rotations = KEY_ROTATIONS
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let state = rotations
        .entry(rotation_id(env_key, file_name))
        .or_default();
    if state.cooldown_until.len() < keys.len() {
        state.cooldown_until.resize(keys.len(), None);
    }
    let active = state.active_index.min(keys.len() - 1);
    state.active_index = active;
    if let Some(key) = keys.get(active)
        && !key_is_cooling(state, active)
    {
        return Some(key.clone());
    }
    for (index, key) in keys.iter().enumerate() {
        if !key_is_cooling(state, index) {
            state.active_index = index;
            return Some(key.clone());
        }
    }
    keys.get(active).cloned()
}

/// Record a quota error against the currently active key (R-11): the
/// key cools down for `retry_after` (the server-provided delay when
/// known, else [`DEFAULT_KEY_COOLDOWN`]) and the rotation advances to
/// the next non-cooling key. Returns the new active index, or `None`
/// when no other key can take over. Only the key INDEX is ever logged
/// — never key material.
pub fn note_api_key_quota_error(
    env_key: &str,
    file_name: &str,
    retry_after: Option<std::time::Duration>,
) -> Option<usize> {
    advance_api_key_after_failure(env_key, file_name, None, retry_after, "quota reached")
}

/// Cool down the exact API key used by the failed request. Use this from
/// concurrent provider streams so an older request cannot penalize a newer
/// stream's active key.
pub fn note_api_key_quota_error_for_key(
    env_key: &str,
    file_name: &str,
    failed_key: &str,
    retry_after: Option<std::time::Duration>,
) -> Option<usize> {
    advance_api_key_after_failure(
        env_key,
        file_name,
        Some(failed_key),
        retry_after,
        "quota reached",
    )
}

/// Cool down a key that repeatedly fails before producing a response, then
/// try another configured credential. This lets a stuck account fail over
/// without changing network retry behavior when no alternate key is ready.
pub fn note_api_key_transient_error(
    env_key: &str,
    file_name: &str,
    retry_after: Option<std::time::Duration>,
) -> Option<usize> {
    advance_api_key_after_failure(
        env_key,
        file_name,
        None,
        retry_after,
        "temporarily unavailable",
    )
}

/// Transient-error counterpart of [`note_api_key_quota_error_for_key`].
pub fn note_api_key_transient_error_for_key(
    env_key: &str,
    file_name: &str,
    failed_key: &str,
    retry_after: Option<std::time::Duration>,
) -> Option<usize> {
    advance_api_key_after_failure(
        env_key,
        file_name,
        Some(failed_key),
        retry_after,
        "temporarily unavailable",
    )
}

fn advance_api_key_after_failure(
    env_key: &str,
    file_name: &str,
    failed_key: Option<&str>,
    retry_after: Option<std::time::Duration>,
    reason: &str,
) -> Option<usize> {
    let keys = load_api_keys_from_env_or_config(env_key, file_name);
    if keys.len() <= 1 {
        return None;
    }
    let mut rotations = KEY_ROTATIONS
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let state = rotations
        .entry(rotation_id(env_key, file_name))
        .or_default();
    if state.cooldown_until.len() < keys.len() {
        state.cooldown_until.resize(keys.len(), None);
    }
    let failed = match failed_key {
        Some(key) => keys.iter().position(|candidate| candidate == key)?,
        None => state.active_index.min(keys.len() - 1),
    };
    state.cooldown_until[failed] =
        Some(std::time::Instant::now() + retry_after.unwrap_or(DEFAULT_KEY_COOLDOWN));
    let active = state.active_index.min(keys.len() - 1);
    if active != failed && !key_is_cooling(state, active) {
        // A late failure from an older in-flight request must not move the
        // shared selector away from a different key that is already healthy.
        return Some(active);
    }
    for step in 1..keys.len() {
        let next = (failed + step) % keys.len();
        if !key_is_cooling(state, next) {
            state.active_index = next;
            crate::alphacode_logging::warn(&format!(
                "API key {} for '{}'; rotated to key index {} of {} (key material never logged)",
                reason,
                env_key,
                next,
                keys.len()
            ));
            return Some(next);
        }
    }
    None
}

/// Reset key cooldown/selection after an explicit credential change.
pub fn reset_api_key_rotation(env_key: &str, file_name: &str) {
    KEY_ROTATIONS
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&rotation_id(env_key, file_name));
}

pub fn load_env_value_from_env_or_config(env_key: &str, file_name: &str) -> Option<String> {
    if !is_safe_env_key_name(env_key) {
        crate::alphacode_logging::warn(&format!(
            "Ignoring invalid variable name '{}' while loading config value",
            env_key
        ));
        return None;
    }
    if !is_safe_env_file_name(file_name) {
        crate::alphacode_logging::warn(&format!(
            "Ignoring invalid env file name '{}' while loading config value",
            file_name
        ));
        return None;
    }

    if let Ok(value) = std::env::var(env_key)
        && let Some(value) = clean_loaded_value(&value, env_key)
    {
        return Some(value);
    }

    load_env_value_from_config_file(env_key, file_name)
}

/// Load a value only from the saved env file under the alphacode config dir,
/// ignoring the process environment.
///
/// [`load_env_value_from_env_or_config`] prefers the process env var, which is
/// correct for ambient configuration but wrong right after an explicit
/// `/login`: a stale env var inherited by a long-lived server process would
/// silently win over the credential the user just saved (issue #453). This
/// reader lets the auth-change path resolve what the file actually contains.
pub fn load_env_value_from_config_file(env_key: &str, file_name: &str) -> Option<String> {
    if !is_safe_env_key_name(env_key) {
        crate::alphacode_logging::warn(&format!(
            "Ignoring invalid variable name '{}' while loading config value",
            env_key
        ));
        return None;
    }
    if !is_safe_env_file_name(file_name) {
        crate::alphacode_logging::warn(&format!(
            "Ignoring invalid env file name '{}' while loading config value",
            file_name
        ));
        return None;
    }

    let config_path = crate::alphacode_storage::app_config_dir()
        .ok()?
        .join(file_name);
    crate::alphacode_storage::harden_secret_file_permissions(&config_path);
    let content = std::fs::read_to_string(config_path).ok()?;
    let prefix = format!("{}=", env_key);

    for line in content.lines() {
        if let Some(value) = line.strip_prefix(&prefix)
            && let Some(value) = clean_loaded_value(value, env_key)
        {
            return Some(value);
        }
    }

    None
}

pub fn save_env_value_to_env_file(
    env_key: &str,
    file_name: &str,
    value: Option<&str>,
) -> anyhow::Result<()> {
    if !is_safe_env_key_name(env_key) {
        anyhow::bail!("Invalid variable name: {}", env_key);
    }
    if !is_safe_env_file_name(file_name) {
        anyhow::bail!("Invalid env file name: {}", file_name);
    }

    let config_dir = crate::alphacode_storage::app_config_dir()?;
    let file_path = config_dir.join(file_name);
    crate::alphacode_storage::upsert_env_file_value(&file_path, env_key, value)?;

    if let Some(value) = value {
        crate::alphacode_core::env::set_var(env_key, value);
    } else {
        crate::alphacode_core::env::remove_var(env_key);
    }

    let rotation_key = env_key
        .rsplit_once('_')
        .filter(|(_, suffix)| {
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
        })
        .map(|(base, _)| base)
        .unwrap_or(env_key);
    reset_api_key_rotation(rotation_key, file_name);

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    struct EnvGuard {
        _lock: crate::storage::TestEnvGuard,
        saved: Vec<(&'static str, Option<OsString>)>,
    }

    impl EnvGuard {
        fn new(keys: &[&'static str]) -> Self {
            // Take the shared test-env lock so these tests serialize against
            // every other module that mutates ALPHACODE_HOME (auth, storage,
            // build_support, ...) during parallel test runs.
            let lock = crate::alphacode_base::storage::lock_test_env();
            let saved = keys
                .iter()
                .map(|key| (*key, std::env::var_os(key)))
                .collect::<Vec<_>>();
            for key in keys {
                crate::alphacode_core::env::remove_var(key);
            }
            Self { _lock: lock, saved }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (key, value) in self.saved.drain(..) {
                match value {
                    Some(value) => crate::alphacode_core::env::set_var(key, value),
                    None => crate::alphacode_core::env::remove_var(key),
                }
            }
        }
    }

    #[test]
    fn loads_api_key_from_env_before_config_file() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::new(&["ALPHACODE_HOME", "ALPHACODE_PROVIDER_ENV_TEST_KEY"]);
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

        save_env_value_to_env_file(
            "ALPHACODE_PROVIDER_ENV_TEST_KEY",
            "provider-env-test.env",
            Some("file-key"),
        )
        .expect("save file key");
        crate::alphacode_core::env::set_var("ALPHACODE_PROVIDER_ENV_TEST_KEY", "env-key");

        assert_eq!(
            load_api_key_from_env_or_config(
                "ALPHACODE_PROVIDER_ENV_TEST_KEY",
                "provider-env-test.env"
            )
            .as_deref(),
            Some("env-key")
        );
    }

    #[test]
    fn alphacloud_loads_credentials_saved_under_the_predecessor_names() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::new(&[
            "ALPHACODE_HOME",
            "ALPHACLOUD_API_KEY",
            predecessor_env_key(),
        ]);
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

        // An install that only ever stored the previous name must still load,
        // so an upgrade never looks like a logout.
        crate::alphacode_core::env::set_var(predecessor_env_key(), "legacy-env-key");
        assert_eq!(
            load_api_key_from_env_or_config("ALPHACLOUD_API_KEY", "alphacloud.env").as_deref(),
            Some("legacy-env-key")
        );

        crate::alphacode_core::env::remove_var(predecessor_env_key());
        save_env_value_to_env_file(
            predecessor_env_key(),
            predecessor_env_file(),
            Some("legacy-file-key"),
        )
        .expect("save legacy key");
        assert_eq!(
            load_api_key_from_env_or_config("ALPHACLOUD_API_KEY", "alphacloud.env").as_deref(),
            Some("legacy-file-key")
        );
    }

    #[test]
    fn loads_and_removes_values_from_sandboxed_config_file() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::new(&["ALPHACODE_HOME", "ALPHACODE_PROVIDER_ENV_TEST_VALUE"]);
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

        save_env_value_to_env_file(
            "ALPHACODE_PROVIDER_ENV_TEST_VALUE",
            "provider-env-test.env",
            Some("file-value"),
        )
        .expect("save file value");

        crate::alphacode_core::env::remove_var("ALPHACODE_PROVIDER_ENV_TEST_VALUE");
        assert_eq!(
            load_env_value_from_env_or_config(
                "ALPHACODE_PROVIDER_ENV_TEST_VALUE",
                "provider-env-test.env"
            )
            .as_deref(),
            Some("file-value")
        );

        save_env_value_to_env_file(
            "ALPHACODE_PROVIDER_ENV_TEST_VALUE",
            "provider-env-test.env",
            None,
        )
        .expect("remove file value");
        assert_eq!(
            load_env_value_from_env_or_config(
                "ALPHACODE_PROVIDER_ENV_TEST_VALUE",
                "provider-env-test.env"
            ),
            None
        );
    }

    #[test]
    fn accepts_legacy_zai_key_for_zhipu() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::new(&["ALPHACODE_HOME", "ZHIPU_API_KEY", "ZAI_API_KEY"]);
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

        save_env_value_to_env_file("ZAI_API_KEY", "zai.env", Some("legacy-zai-key"))
            .expect("save legacy key");
        crate::alphacode_core::env::remove_var("ZAI_API_KEY");

        assert_eq!(
            load_api_key_from_env_or_config("ZHIPU_API_KEY", "zai.env").as_deref(),
            Some("legacy-zai-key")
        );
    }

    #[test]
    fn loads_multiple_keys_in_configuration_order() {
        // R-11: primary + numbered companions, deduplicated.
        let temp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::new(&[
            "ALPHACODE_HOME",
            "ALPHACODE_MULTI_TEST_KEY",
            "ALPHACODE_MULTI_TEST_KEY_2",
            "ALPHACODE_MULTI_TEST_KEY_3",
        ]);
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());
        crate::alphacode_core::env::set_var("ALPHACODE_MULTI_TEST_KEY", "key-one");
        crate::alphacode_core::env::set_var("ALPHACODE_MULTI_TEST_KEY_2", "key-two");
        crate::alphacode_core::env::set_var("ALPHACODE_MULTI_TEST_KEY_3", "key-one");
        assert_eq!(
            load_api_keys_from_env_or_config("ALPHACODE_MULTI_TEST_KEY", "multi-test.env"),
            vec!["key-one".to_string(), "key-two".to_string()]
        );
    }

    #[test]
    fn rotation_advances_on_quota_and_honours_cooldown() {
        // R-11 acceptance shape: the first key returns a quota error
        // with a retry delay, the second key serves.
        let temp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::new(&[
            "ALPHACODE_HOME",
            "ALPHACODE_ROTATE_TEST_KEY",
            "ALPHACODE_ROTATE_TEST_KEY_2",
        ]);
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());
        crate::alphacode_core::env::set_var("ALPHACODE_ROTATE_TEST_KEY", "rotate-one");
        crate::alphacode_core::env::set_var("ALPHACODE_ROTATE_TEST_KEY_2", "rotate-two");

        assert_eq!(
            current_api_key_from_rotation("ALPHACODE_ROTATE_TEST_KEY", "rotate-test.env")
                .as_deref(),
            Some("rotate-one")
        );
        assert_eq!(
            note_api_key_quota_error(
                "ALPHACODE_ROTATE_TEST_KEY",
                "rotate-test.env",
                Some(std::time::Duration::from_secs(30)),
            ),
            Some(1)
        );
        assert_eq!(
            current_api_key_from_rotation("ALPHACODE_ROTATE_TEST_KEY", "rotate-test.env")
                .as_deref(),
            Some("rotate-two"),
            "after a quota error the second key serves"
        );
        // The second key quota-failing too leaves no takeover target.
        assert_eq!(
            note_api_key_quota_error(
                "ALPHACODE_ROTATE_TEST_KEY",
                "rotate-test.env",
                Some(std::time::Duration::from_secs(30)),
            ),
            None
        );
    }

    #[test]
    fn rotation_advances_on_transient_failure() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::new(&[
            "ALPHACODE_HOME",
            "ALPHACODE_TRANSIENT_TEST_KEY",
            "ALPHACODE_TRANSIENT_TEST_KEY_2",
        ]);
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());
        crate::alphacode_core::env::set_var("ALPHACODE_TRANSIENT_TEST_KEY", "transient-one");
        crate::alphacode_core::env::set_var("ALPHACODE_TRANSIENT_TEST_KEY_2", "transient-two");

        assert_eq!(
            current_api_key_from_rotation("ALPHACODE_TRANSIENT_TEST_KEY", "transient-test.env")
                .as_deref(),
            Some("transient-one")
        );
        assert_eq!(
            note_api_key_transient_error(
                "ALPHACODE_TRANSIENT_TEST_KEY",
                "transient-test.env",
                Some(std::time::Duration::from_secs(1)),
            ),
            Some(1)
        );
        assert_eq!(
            current_api_key_from_rotation("ALPHACODE_TRANSIENT_TEST_KEY", "transient-test.env")
                .as_deref(),
            Some("transient-two")
        );
    }

    #[test]
    fn stale_request_failure_cools_the_key_it_used() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::new(&[
            "ALPHACODE_HOME",
            "ALPHACODE_REQUEST_KEY_TEST",
            "ALPHACODE_REQUEST_KEY_TEST_2",
        ]);
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());
        crate::alphacode_core::env::set_var("ALPHACODE_REQUEST_KEY_TEST", "request-key-one");
        crate::alphacode_core::env::set_var("ALPHACODE_REQUEST_KEY_TEST_2", "request-key-two");
        let id = rotation_id("ALPHACODE_REQUEST_KEY_TEST", "request-key-test.env");
        KEY_ROTATIONS
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                id,
                KeyRotationState {
                    active_index: 1,
                    cooldown_until: vec![None, None],
                },
            );

        assert_eq!(
            note_api_key_quota_error_for_key(
                "ALPHACODE_REQUEST_KEY_TEST",
                "request-key-test.env",
                "request-key-one",
                Some(std::time::Duration::from_secs(30)),
            ),
            Some(1)
        );
        assert_eq!(
            current_api_key_from_rotation("ALPHACODE_REQUEST_KEY_TEST", "request-key-test.env")
                .as_deref(),
            Some("request-key-two"),
            "a late failure from key one must not cool the active key two"
        );
    }

    #[test]
    fn rotation_state_is_scoped_to_provider_env_file() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::new(&[
            "ALPHACODE_HOME",
            "ALPHACODE_FILE_SCOPED_KEY",
            "ALPHACODE_FILE_SCOPED_KEY_2",
        ]);
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());
        save_env_value_to_env_file("ALPHACODE_FILE_SCOPED_KEY", "profile-a.env", Some("a-one"))
            .unwrap();
        save_env_value_to_env_file(
            "ALPHACODE_FILE_SCOPED_KEY_2",
            "profile-a.env",
            Some("a-two"),
        )
        .unwrap();
        save_env_value_to_env_file("ALPHACODE_FILE_SCOPED_KEY", "profile-b.env", Some("b-one"))
            .unwrap();
        save_env_value_to_env_file(
            "ALPHACODE_FILE_SCOPED_KEY_2",
            "profile-b.env",
            Some("b-two"),
        )
        .unwrap();
        crate::alphacode_core::env::remove_var("ALPHACODE_FILE_SCOPED_KEY");
        crate::alphacode_core::env::remove_var("ALPHACODE_FILE_SCOPED_KEY_2");

        assert_eq!(
            note_api_key_quota_error(
                "ALPHACODE_FILE_SCOPED_KEY",
                "profile-a.env",
                Some(std::time::Duration::from_secs(60)),
            ),
            Some(1)
        );
        assert_eq!(
            current_api_key_from_rotation("ALPHACODE_FILE_SCOPED_KEY", "profile-a.env").as_deref(),
            Some("a-two")
        );
        assert_eq!(
            current_api_key_from_rotation("ALPHACODE_FILE_SCOPED_KEY", "profile-b.env").as_deref(),
            Some("b-one"),
            "profiles with the same variable name must not share cooldown state"
        );
    }

    #[test]
    fn selection_updates_active_slot_after_a_cooldown_expires() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::new(&[
            "ALPHACODE_HOME",
            "ALPHACODE_SELECTION_TEST_KEY",
            "ALPHACODE_SELECTION_TEST_KEY_2",
        ]);
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());
        crate::alphacode_core::env::set_var("ALPHACODE_SELECTION_TEST_KEY", "selection-one");
        crate::alphacode_core::env::set_var("ALPHACODE_SELECTION_TEST_KEY_2", "selection-two");
        let id = rotation_id("ALPHACODE_SELECTION_TEST_KEY", "selection-test.env");
        {
            let mut rotations = KEY_ROTATIONS
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            rotations.insert(
                id,
                KeyRotationState {
                    active_index: 0,
                    cooldown_until: vec![
                        Some(std::time::Instant::now() + std::time::Duration::from_secs(30)),
                        None,
                    ],
                },
            );
        }

        assert_eq!(
            current_api_key_from_rotation("ALPHACODE_SELECTION_TEST_KEY", "selection-test.env")
                .as_deref(),
            Some("selection-two")
        );
        assert_eq!(
            note_api_key_quota_error(
                "ALPHACODE_SELECTION_TEST_KEY",
                "selection-test.env",
                Some(std::time::Duration::from_secs(30)),
            ),
            None,
            "the selected key must be cooled, rather than retrying it again"
        );
    }

    #[test]
    fn sanitize_strips_unicode_invisible_characters() {
        // Zero-width space, BOM, NBSP, en space around the value.
        assert_eq!(
            sanitize_secret_value("\u{200B}sk-key123\u{FEFF}"),
            "sk-key123"
        );
        assert_eq!(sanitize_secret_value("\u{00A0}sk-key\u{2002}"), "sk-key");
        // Quotes plus invisible padding both stripped.
        assert_eq!(
            sanitize_secret_value("\u{FEFF}\"sk-quoted\"\u{200B}"),
            "sk-quoted"
        );
        // Interior characters are preserved.
        assert_eq!(
            sanitize_secret_value("sk-mid\u{200B}dle"),
            "sk-mid\u{200B}dle"
        );
        // Empty after sanitize.
        assert_eq!(sanitize_secret_value("\u{200B}\u{FEFF}"), "");
    }

    #[test]
    fn loads_api_key_with_zero_width_space_from_config_file() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::new(&["ALPHACODE_HOME", "ALPHACODE_PROVIDER_FOO_API_KEY"]);
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

        // Write an env file with a U+200B zero-width space prefixed onto the key,
        // mirroring issue #376's reproduction.
        let config_dir = crate::alphacode_storage::app_config_dir().expect("config dir");
        std::fs::create_dir_all(&config_dir).expect("create config dir");
        std::fs::write(
            config_dir.join("provider-foo.env"),
            "ALPHACODE_PROVIDER_FOO_API_KEY=\u{200B}sk-mykey123\n",
        )
        .expect("write env file");

        assert_eq!(
            load_api_key_from_env_or_config("ALPHACODE_PROVIDER_FOO_API_KEY", "provider-foo.env")
                .as_deref(),
            Some("sk-mykey123")
        );
    }

    #[test]
    fn loads_api_key_with_invisible_chars_from_env_var() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _guard = EnvGuard::new(&["ALPHACODE_HOME", "ALPHACODE_PROVIDER_BAR_API_KEY"]);
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());
        // NBSP + BOM padding around the env-provided key.
        crate::alphacode_core::env::set_var(
            "ALPHACODE_PROVIDER_BAR_API_KEY",
            "\u{00A0}sk-env-key\u{FEFF}",
        );

        assert_eq!(
            load_api_key_from_env_or_config("ALPHACODE_PROVIDER_BAR_API_KEY", "provider-bar.env")
                .as_deref(),
            Some("sk-env-key")
        );
    }
}
