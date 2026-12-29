use anyhow::Result;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::io::Write;
use std::path::{Path, PathBuf};

#[cfg(windows)]
use std::collections::{HashMap, HashSet};
#[cfg(windows)]
use std::sync::{LazyLock, Mutex};
#[cfg(windows)]
use std::time::{Duration, Instant};

#[cfg(windows)]
const SECRET_HARDEN_CACHE_TTL: Duration = Duration::from_secs(60);
#[cfg(windows)]
const SECRET_HARDEN_FAILURE_BACKOFF: Duration = Duration::from_secs(5);
#[cfg(windows)]
const SECRET_HARDEN_DEFER_DELAY: Duration = Duration::from_secs(30);

#[cfg(windows)]
#[derive(Clone, Copy)]
enum SecretHardenAttempt {
    InFlight,
    Succeeded(Instant),
    Failed(Instant),
}

#[cfg(windows)]
#[derive(Default)]
struct SecretHardenState {
    directories: HashMap<PathBuf, SecretHardenAttempt>,
    files: HashMap<PathBuf, SecretHardenAttempt>,
    pending_directories: HashSet<PathBuf>,
    pending_files: HashSet<PathBuf>,
    worker_running: bool,
}

#[cfg(windows)]
impl SecretHardenState {
    /// Queue a path for best-effort hardening. Returns true when the caller
    /// should start the single worker for this process.
    fn enqueue(&mut self, path: &Path, directory: bool, now: Instant) -> bool {
        let attempted = if directory {
            &self.directories
        } else {
            &self.files
        };
        let should_suppress = match attempted.get(path) {
            Some(SecretHardenAttempt::InFlight) => true,
            Some(SecretHardenAttempt::Succeeded(attempted_at)) => {
                now.saturating_duration_since(*attempted_at) < SECRET_HARDEN_CACHE_TTL
            }
            Some(SecretHardenAttempt::Failed(attempted_at)) => {
                now.saturating_duration_since(*attempted_at) < SECRET_HARDEN_FAILURE_BACKOFF
            }
            None => false,
        };
        if should_suppress {
            return false;
        }

        if directory {
            self.pending_directories.insert(path.to_path_buf());
        } else {
            self.pending_files.insert(path.to_path_buf());
        }
        if self.worker_running {
            false
        } else {
            self.worker_running = true;
            true
        }
    }
}

#[cfg(windows)]
static SECRET_HARDEN_STATE: LazyLock<Mutex<SecretHardenState>> =
    LazyLock::new(|| Mutex::new(SecretHardenState::default()));

mod active_pids;
pub use active_pids::{
    SessionCounts, SessionPresence, StreamingGuard, active_pids_dir, active_session_ids,
    find_active_session_id_by_pid, internal_pids_dir, mark_streaming, register_active_pid,
    session_counts, session_is_internal, session_presence, set_session_internal,
    streaming_pids_dir, unmark_streaming, unregister_active_pid, user_session_counts,
    user_session_presence,
};

/// Platform-aware runtime directory for sockets and ephemeral state.
///
/// - Linux: `$XDG_RUNTIME_DIR` (typically `/run/user/<uid>`)
/// - macOS: `$TMPDIR` (per-user, e.g. `/var/folders/xx/.../T/`)
/// - Fallback: `std::env::temp_dir()`
///
/// Can be overridden with `$ALPHACODE_RUNTIME_DIR`.
pub fn runtime_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("ALPHACODE_RUNTIME_DIR") {
        return PathBuf::from(dir);
    }
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        return PathBuf::from(dir);
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(dir) = std::env::var("TMPDIR") {
            return PathBuf::from(dir);
        }
    }

    let dir = fallback_runtime_dir();
    ensure_private_runtime_dir(&dir);
    dir
}

fn fallback_runtime_dir() -> PathBuf {
    std::env::temp_dir().join(format!("alphacode-{}", runtime_user_discriminator()))
}

#[cfg(unix)]
fn runtime_user_discriminator() -> String {
    unsafe { libc::geteuid() }.to_string()
}

#[cfg(not(unix))]
fn runtime_user_discriminator() -> String {
    // Windows named pipes are machine-global (unlike per-uid filesystem
    // sockets), so two Windows sessions of the same user (console + RDP, or
    // two service logons) share `%TEMP%` and would otherwise resolve the
    // same pipe name: the second daemon silently steals the first daemon's
    // connections. `SESSIONNAME` distinguishes console/RDP/RDS sessions;
    // `ALPHACODE_SESSION_TAG` covers exotic service hosts. Keep this logic
    // byte-identical to `alphacode_harness_api::sockets` so the API socket
    // always lands beside the daemon socket.
    let raw = std::env::var("SESSIONNAME")
        .or_else(|_| std::env::var("ALPHACODE_SESSION_TAG"))
        .map(|value| format!("{}-", sanitize_discriminator(&value)))
        .unwrap_or_default();
    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .map(|value| sanitize_discriminator(&value))
        .unwrap_or_else(|_| "user".to_string());
    format!("{user}-{raw}main")
}

#[cfg(not(unix))]
fn sanitize_discriminator(raw: &str) -> String {
    let sanitized: String = raw
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        .take(64)
        .collect();
    if sanitized.is_empty() {
        "main".to_string()
    } else {
        sanitized
    }
}

fn ensure_private_runtime_dir(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        // Create with mode 0700 in the same syscall that creates the
        // directory, so a fallback runtime dir under a shared temp dir is
        // never briefly world-traversable (create_dir_all + chmod left that
        // window and silently raced another local user planting files).
        match std::fs::DirBuilder::new().mode(0o700).create(path) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => {
                crate::alphacode_logging::warn(&format!(
                    "Failed to create runtime dir {}: {}",
                    path.display(),
                    e
                ));
                return;
            }
        }
        // Pre-existing directory: tighten a legacy permissive mode. A chmod
        // failure is logged, not swallowed — a runtime dir we cannot make
        // private holds sockets other local users could connect to.
        if let Err(e) = crate::alphacode_core::fs::set_directory_permissions_owner_only(path) {
            crate::alphacode_logging::warn(&format!(
                "Failed to restrict runtime dir {} to owner-only: {}",
                path.display(),
                e
            ));
        }
    }
    #[cfg(not(unix))]
    {
        if let Err(e) = std::fs::create_dir_all(path) {
            crate::alphacode_logging::warn(&format!(
                "Failed to create runtime dir {}: {}",
                path.display(),
                e
            ));
        }
    }
}

/// The `ALPHACODE_HOME` override, resolved safely.
///
/// Empty/whitespace values are ignored (they previously resolved every
/// config and credential path relative to the cwd, so running inside an
/// untrusted repo loaded attacker-planted config and state "vanished"
/// per launch directory). Relative values are absolutized against the
/// cwd once, here, so every consumer sees the same directory.
pub fn alphacode_home_override() -> Option<PathBuf> {
    resolve_alphacode_home(std::env::var("ALPHACODE_HOME").ok().as_deref())
}

/// Pure core of [`alphacode_home_override`], split out for testing
/// without mutating process-global env.
fn resolve_alphacode_home(raw: Option<&str>) -> Option<PathBuf> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(trimmed);
    if path.is_absolute() {
        Some(path)
    } else {
        // std::path::absolute normalizes `.`/`..` lexically without
        // requiring the path to exist.
        std::path::absolute(&path).ok().or(Some(path))
    }
}

pub fn alphacode_dir() -> Result<PathBuf> {
    if let Some(path) = alphacode_home_override() {
        return Ok(path);
    }

    // In tests, an unset `ALPHACODE_HOME` must never resolve to the developer's
    // real `~/.alphacode`. `ALPHACODE_HOME` is process-global and many tests
    // scope their own temp home and restore the previous value, so any reader
    // running in that window would otherwise read the user's real credentials,
    // catalog and session state - and every assertion about them becomes
    // machine-dependent. The scratch home below is where those tests already
    // keep their shared state.
    #[cfg(test)]
    {
        Ok(shared_test_alphacode_home())
    }
    #[cfg(not(test))]
    {
        let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("No home directory"))?;
        Ok(home.join(".alphacode"))
    }
}

/// The process-wide scratch `ALPHACODE_HOME` shared by tests that do not scope
/// their own, and the fallback whenever `ALPHACODE_HOME` is unset in a test
/// build.
#[cfg(any(test, feature = "test-support"))]
pub fn shared_test_alphacode_home() -> PathBuf {
    static TEST_HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    TEST_HOME
        .get_or_init(|| {
            let path =
                std::env::temp_dir().join(format!("alphacode-test-home-{}", std::process::id()));
            let _ = std::fs::create_dir_all(&path);
            path
        })
        .clone()
}

pub fn logs_dir() -> Result<PathBuf> {
    Ok(alphacode_dir()?.join("logs"))
}

/// Durable state directory for state that must survive reboots.
///
/// [`runtime_dir`] typically resolves to a tmpfs (for example
/// `/run/user/<uid>` on Linux) that is wiped on reboot, so it must only hold
/// sockets and truly ephemeral state. State that has to outlive a reboot,
/// such as swarm plans and member records, belongs here instead: it resolves
/// to `~/.alphacode/state` (respecting `ALPHACODE_HOME`).
///
/// When `ALPHACODE_RUNTIME_DIR` is set (tests and sandboxed temp servers), it
/// takes precedence so isolated runs never touch the real alphacode home.
pub fn durable_state_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("ALPHACODE_RUNTIME_DIR") {
        return PathBuf::from(dir).join("durable-state");
    }
    match alphacode_dir() {
        Ok(dir) => dir.join("state"),
        Err(_) => runtime_dir().join("durable-state"),
    }
}

/// Resolve alphacode's app-owned config directory.
///
/// Default location is the platform config dir + `alphacode` (for example
/// `~/.config/alphacode` on Linux). When `ALPHACODE_HOME` is set, sandbox this under
/// `$ALPHACODE_HOME/config/alphacode` so self-dev/tests do not leak into the user's
/// real config directory.
pub fn app_config_dir() -> Result<PathBuf> {
    if let Some(path) = alphacode_home_override() {
        return Ok(path.join("config").join("alphacode"));
    }

    let config_dir =
        dirs::config_dir().ok_or_else(|| anyhow::anyhow!("No config directory found"))?;
    Ok(config_dir.join("alphacode"))
}

/// Resolve a path under the user's home directory, but sandbox it under
/// `$ALPHACODE_HOME/external/` when `ALPHACODE_HOME` is set.
///
/// This keeps external provider auth files isolated during tests and sandboxed
/// runs without changing default on-disk locations for normal users.
pub fn user_home_path(relative: impl AsRef<Path>) -> Result<PathBuf> {
    let relative = relative.as_ref();
    if relative.is_absolute() {
        anyhow::bail!(
            "user_home_path expects a relative path, got {}",
            relative.display()
        );
    }

    if let Some(path) = alphacode_home_override() {
        return Ok(path.join("external").join(relative));
    }

    let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("No home directory"))?;
    Ok(home.join(relative))
}

/// Best-effort startup hardening for local config dirs that may store credentials.
///
/// This intentionally ignores failures so startup does not fail on exotic
/// filesystems, but it narrows exposure on typical Unix systems.
pub fn harden_user_config_permissions() {
    #[cfg(windows)]
    {
        if let Some(config_dir) = dirs::config_dir() {
            let alphacode_config_dir = config_dir.join("alphacode");
            if alphacode_config_dir.exists() {
                schedule_windows_path_hardening(&alphacode_config_dir, true);
            }
        }

        if let Ok(alphacode_home) = alphacode_dir()
            && alphacode_home.exists()
        {
            schedule_windows_path_hardening(&alphacode_home, true);
        }
    }

    #[cfg(not(windows))]
    {
        if let Some(config_dir) = dirs::config_dir() {
            let alphacode_config_dir = config_dir.join("alphacode");
            if alphacode_config_dir.exists() {
                let _ = crate::alphacode_core::fs::set_directory_permissions_owner_only(
                    &alphacode_config_dir,
                );
            }
        }

        if let Ok(alphacode_home) = alphacode_dir()
            && alphacode_home.exists()
        {
            let _ =
                crate::alphacode_core::fs::set_directory_permissions_owner_only(&alphacode_home);
        }
    }
}

/// Best-effort hardening for a secret-bearing file and its parent directory.
///
/// This is used before reading credential files so legacy permissive modes can
/// be tightened opportunistically.
pub fn harden_secret_file_permissions(path: &Path) {
    #[cfg(windows)]
    {
        harden_secret_file_permissions_windows(path);
    }

    #[cfg(not(windows))]
    {
        if let Some(parent) = path.parent() {
            let _ = crate::alphacode_core::fs::set_directory_permissions_owner_only(parent);
        }
        if path.exists() {
            let _ = crate::alphacode_core::fs::set_permissions_owner_only(path);
        }
    }
}

#[cfg(windows)]
fn harden_secret_file_permissions_windows(path: &Path) {
    // Windows ACL replacement is substantially more expensive than chmod and
    // security products can amplify it into seconds. Credential readers call
    // this helper frequently, including on the startup and TUI render paths.
    // Read-time hardening is opportunistic, while Alphacode's own secret writes
    // harden synchronously below. Defer the opportunistic repair so first-frame
    // latency does not inherit multi-second SetNamedSecurityInfoW calls. The
    // worker coalesces repeated probes and retries paths after a short TTL.
    if let Some(parent) = path.parent() {
        schedule_windows_path_hardening(parent, true);
    }
    if path.exists() {
        schedule_windows_path_hardening(path, false);
    }
}

#[cfg(windows)]
fn schedule_windows_path_hardening(path: &Path, directory: bool) {
    let should_spawn = {
        let Ok(mut state) = SECRET_HARDEN_STATE.lock() else {
            return;
        };
        state.enqueue(path, directory, Instant::now())
    };

    if !should_spawn {
        return;
    }

    if std::thread::Builder::new()
        .name("alphacode-windows-acl-harden".to_string())
        .spawn(|| {
            std::thread::sleep(SECRET_HARDEN_DEFER_DELAY);
            run_windows_hardening_worker();
        })
        .is_err()
        && let Ok(mut state) = SECRET_HARDEN_STATE.lock()
    {
        state.worker_running = false;
    }
}

#[cfg(windows)]
fn run_windows_hardening_worker() {
    loop {
        let (directories, files) = {
            let Ok(mut state) = SECRET_HARDEN_STATE.lock() else {
                return;
            };
            if state.pending_directories.is_empty() && state.pending_files.is_empty() {
                state.worker_running = false;
                return;
            }
            let directories = std::mem::take(&mut state.pending_directories);
            let files = std::mem::take(&mut state.pending_files);
            // Mark attempts before releasing the lock. Otherwise render-time
            // probes can requeue the same paths while a slow ACL call is in
            // flight, keeping the worker in an endless hardening loop.
            for path in &directories {
                state
                    .directories
                    .insert(path.clone(), SecretHardenAttempt::InFlight);
            }
            for path in &files {
                state
                    .files
                    .insert(path.clone(), SecretHardenAttempt::InFlight);
            }
            (directories, files)
        };

        let mut directory_results = Vec::with_capacity(directories.len());
        for path in &directories {
            let succeeded =
                crate::alphacode_core::fs::set_directory_permissions_owner_only(path).is_ok();
            directory_results.push((path.clone(), succeeded));
        }
        let mut file_results = Vec::with_capacity(files.len());
        for path in &files {
            let succeeded = !path.exists()
                || crate::alphacode_core::fs::set_permissions_owner_only(path).is_ok();
            file_results.push((path.clone(), succeeded));
        }

        let Ok(mut state) = SECRET_HARDEN_STATE.lock() else {
            return;
        };
        let completed_at = Instant::now();
        for (path, succeeded) in directory_results {
            state.directories.insert(
                path,
                if succeeded {
                    SecretHardenAttempt::Succeeded(completed_at)
                } else {
                    SecretHardenAttempt::Failed(completed_at)
                },
            );
        }
        for (path, succeeded) in file_results {
            state.files.insert(
                path,
                if succeeded {
                    SecretHardenAttempt::Succeeded(completed_at)
                } else {
                    SecretHardenAttempt::Failed(completed_at)
                },
            );
        }
        if state.pending_directories.is_empty() && state.pending_files.is_empty() {
            state.worker_running = false;
            return;
        }
        // New paths arrived while the ACL calls were running. Process them in
        // this worker without another startup delay.
        drop(state);
    }
}

/// Validate an external auth file managed by another tool before reading it.
///
/// alphacode intentionally avoids mutating these files. We also reject obvious risky
/// cases like symlinks so a remembered trust decision stays bound to a real file
/// path rather than an arbitrary redirect.
pub fn validate_external_auth_file(path: &Path) -> Result<PathBuf> {
    let metadata = std::fs::symlink_metadata(path).map_err(|e| {
        anyhow::anyhow!(
            "Failed to inspect external auth file {}: {}",
            path.display(),
            e
        )
    })?;
    if metadata.file_type().is_symlink() {
        anyhow::bail!(
            "Refusing to read external auth file via symlink: {}",
            path.display()
        );
    }
    if !metadata.is_file() {
        anyhow::bail!(
            "External auth path is not a regular file: {}",
            path.display()
        );
    }
    std::fs::canonicalize(path).map_err(|e| {
        anyhow::anyhow!(
            "Failed to canonicalize external auth file {}: {}",
            path.display(),
            e
        )
    })
}

pub fn ensure_dir(path: &Path) -> Result<()> {
    if !path.exists() {
        std::fs::create_dir_all(path)?;
    }
    // Tighten pre-existing directories too: a legacy `~/.alphacode/logs`
    // or `engagements/` created with a loose umask otherwise keeps those
    // permissions forever, with secret-bearing files inside. Best-effort
    // with a warning — an exotic filesystem that cannot express
    // owner-only must not brick startup, but the failure is never silent.
    if let Err(error) = crate::alphacode_core::fs::set_directory_permissions_owner_only(path) {
        crate::alphacode_logging::warn(&format!(
            "Failed to restrict {} to owner-only: {error}",
            path.display()
        ));
    }
    Ok(())
}

pub fn write_text_secret(path: &Path, content: &str) -> Result<()> {
    write_bytes_inner(path, content.as_bytes(), true, true)
}

pub fn upsert_env_file_value(path: &Path, env_key: &str, value: Option<&str>) -> Result<()> {
    let mut key_bytes = env_key.bytes();
    let key_is_safe = key_bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && key_bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    if !key_is_safe {
        anyhow::bail!("invalid environment variable name");
    }
    if value.is_some_and(|value| value.contains(['\r', '\n'])) {
        anyhow::bail!("environment variable value cannot contain a newline");
    }

    // Serialize the read-modify-write within this process; the write
    // itself is staged+renamed (atomic) via `write_text_secret`.
    static ENV_FILE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = ENV_FILE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    // A read error is NOT an empty file: treating an AV-locked or
    // non-UTF-8 env file as empty rewrote it with only this one key,
    // destroying every other stored credential. Only NotFound means
    // "start fresh"; anything else aborts with the file untouched.
    let existing = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(anyhow::anyhow!(
                "refusing to rewrite env file {}: could not read existing contents ({error})",
                path.display()
            ));
        }
    };
    let prefix = format!("{}=", env_key);

    let mut lines = Vec::new();
    let mut replaced = false;
    for line in existing.lines() {
        if line.starts_with(&prefix) {
            // Collapse duplicate keys to the single new value (or drop
            // them all on removal) instead of rewriting every copy.
            if !replaced && let Some(value) = value {
                lines.push(format!("{}={}", env_key, value));
            }
            replaced = true;
        } else {
            lines.push(line.to_string());
        }
    }

    if !replaced && let Some(value) = value {
        lines.push(format!("{}={}", env_key, value));
    }

    let mut content = lines.join("\n");
    if !content.is_empty() {
        content.push('\n');
    }
    write_text_secret(path, &content)?;
    if value.is_none() {
        // Removal is logout semantics: the staged write just hard-linked
        // the pre-removal file (with the secret) to `.bak`. Prune it so
        // the credential does not survive in the backup or get
        // resurrected by corrupt-primary recovery.
        prune_backup(path)?;
    }
    Ok(())
}

/// Remove the `.bak` sibling staged writes keep beside `path`.
///
/// Logout paths must call this (or [`remove_file_and_backup`]): the
/// backup of a credential file is itself a credential file, and
/// leaving it behind both retains the secret on disk and lets
/// corrupt-primary recovery resurrect a logged-out session.
/// The `.bak` sibling for `path`: `.bak` appended to the *full* file
/// name (`auth.json.bak`). The legacy stem form (`auth.bak`) collided
/// across extensions — `anthropic.env` and `anthropic.json` shared one
/// backup, so recovery could cross-restore the wrong credential file.
pub fn backup_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".bak");
    path.with_file_name(name)
}

/// Pre-rename backup name (`auth.bak`), still read/pruned for migration.
pub fn legacy_backup_path(path: &Path) -> PathBuf {
    path.with_extension("bak")
}

pub fn prune_backup(path: &Path) -> Result<()> {
    // Both names: a legacy backup of a credential file is still a
    // credential file after the rename.
    for bak_path in [backup_path(path), legacy_backup_path(path)] {
        match std::fs::remove_file(&bak_path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(anyhow::anyhow!(
                    "failed to remove backup {}: {error}",
                    bak_path.display()
                ));
            }
        }
    }
    Ok(())
}

/// Remove `path` and its `.bak` backup. Missing files are fine.
pub fn remove_file_and_backup(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    prune_backup(path)
}

pub fn write_json<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    write_json_inner(path, value, true, false)
}

pub fn write_json_secret<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    write_json_inner(path, value, true, true)
}

/// Fast JSON write: atomic rename but no fsync. Good for frequent saves where
/// durability on power loss is not critical (e.g., session saves during tool execution).
/// Data is still safe against process crashes (atomic rename protects against partial writes).
/// Fast secret JSON write: owner-only file + directory, atomic rename,
/// streamed, but no fsync. For frequent state saves that embed operator
/// credentials (engagement session/identity headers), where
/// [`write_json_secret`]'s durability fsync + whole-value allocation
/// would tax every tool call.
pub fn write_json_fast_secret<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    write_staged(path, false, true, 64 * 1024, |writer| {
        serde_json::to_writer(writer, value)?;
        Ok(())
    })
}

pub fn write_json_fast<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    // Stream snapshots straight into the staged file. A second contiguous
    // allocation the size of a long session can exhaust memory at save time.
    write_staged(path, false, false, 64 * 1024, |writer| {
        serde_json::to_writer(writer, value)?;
        Ok(())
    })
}

/// Atomically write raw bytes to `path` (temp file + rename), fsync'd for
/// durability. Used for editing user config files where a torn write would be
/// catastrophic.
pub fn write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    write_bytes_inner(path, bytes, true, false)
}

/// Rename `from` over `to`, retrying the transient failures Windows reports
/// for a destination that another handle happens to have open.
///
/// `std::fs::rename` maps to `MoveFileExW(MOVEFILE_REPLACE_EXISTING)` on
/// Windows, which fails with `ERROR_ACCESS_DENIED`/`ERROR_SHARING_VIOLATION`
/// while *any* handle to `to` is open - including the microseconds-long one our
/// own process holds during a concurrent read or save of the same file. That
/// is not a data error and it clears on its own, so a short bounded retry turns
/// a spurious "save failed" into a success instead of surfacing a failure the
/// caller cannot act on. On Unix `rename` is atomic and ignores open handles,
/// so it is called directly.
pub fn rename_replacing(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(not(windows))]
    {
        std::fs::rename(from, to)
    }
    #[cfg(windows)]
    {
        // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION.
        const TRANSIENT: [i32; 3] = [5, 32, 33];
        const ATTEMPTS: u32 = 10;
        let mut attempt = 0;
        loop {
            match std::fs::rename(from, to) {
                Ok(()) => return Ok(()),
                Err(error)
                    if attempt + 1 < ATTEMPTS
                        && error
                            .raw_os_error()
                            .is_some_and(|code| TRANSIENT.contains(&code)) =>
                {
                    attempt += 1;
                    std::thread::sleep(Duration::from_millis(1 << attempt.min(4)));
                }
                Err(error) => return Err(error),
            }
        }
    }
}

fn write_json_inner<T: Serialize + ?Sized>(
    path: &Path,
    value: &T,
    durable: bool,
    secret: bool,
) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    write_bytes_inner(path, &bytes, durable, secret)
}

fn write_bytes_inner(path: &Path, bytes: &[u8], durable: bool, secret: bool) -> Result<()> {
    write_staged(path, durable, secret, 8192, |writer| {
        writer.write_all(bytes)?;
        Ok(())
    })
}

fn write_staged(
    path: &Path,
    durable: bool,
    secret: bool,
    capacity: usize,
    write: impl FnOnce(&mut std::io::BufWriter<std::fs::File>) -> Result<()>,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        ensure_dir(parent)?;
        if secret {
            // Writes remain strict even though read-time legacy repair is
            // deferred on Windows. Harden the container before any secret
            // bytes are created so a permissive inherited ACL is never
            // published, even briefly.
            crate::alphacode_core::fs::set_directory_permissions_owner_only(parent)?;
        }
    }

    let pid = std::process::id();
    let nonce: u64 = rand::random();
    let tmp_path = path.with_extension(format!("tmp.{}.{}", pid, nonce));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)?;

    let result = (|| -> Result<()> {
        if secret {
            crate::alphacode_core::fs::set_permissions_owner_only(&tmp_path)?;
        }
        let mut writer = std::io::BufWriter::with_capacity(capacity, file);
        write(&mut writer)?;
        let file = writer
            .into_inner()
            .map_err(|e| anyhow::anyhow!("flush failed: {}", e))?;

        if durable {
            file.sync_all()?;
        }
        drop(file);

        if path.exists() {
            let bak_path = backup_path(path);
            if secret {
                crate::alphacode_core::fs::set_permissions_owner_only(path)?;
            }
            // Stage the backup beside the primary. Replacing either name
            // leaves the old primary readable until the final atomic rename.
            let staged_backup = backup_path(path).with_extension(format!("tmp.{pid}.{nonce}"));
            // Hard-link is the cheap path, but FAT/exFAT/network mounts
            // reject it; without a copy fallback those filesystems never
            // get a backup at all and recovery has nothing to restore.
            let staged = std::fs::hard_link(path, &staged_backup)
                .or_else(|_| std::fs::copy(path, &staged_backup).map(|_| ()));
            match staged {
                Ok(()) => {
                    if secret {
                        let _ =
                            crate::alphacode_core::fs::set_permissions_owner_only(&staged_backup);
                    }
                    let _ = rename_replacing(&staged_backup, &bak_path);
                    // On Unix, a rename between two names for the same inode
                    // can succeed without removing the staged name.
                    let _ = std::fs::remove_file(&staged_backup);
                }
                Err(error) => {
                    // No path in the message: this writer also
                    // handles secret files, and logging their paths
                    // is flagged as cleartext sensitive logging.
                    eprintln!(
                        "warning: could not stage backup ({error}); continuing without a .bak"
                    );
                }
            }
            if secret && bak_path.exists() {
                crate::alphacode_core::fs::set_permissions_owner_only(&bak_path)?;
            }
        }

        rename_replacing(&tmp_path, path)?;
        if secret {
            crate::alphacode_core::fs::set_permissions_owner_only(path)?;
        }

        #[cfg(unix)]
        if durable
            && let Some(parent) = path.parent()
            && let Ok(dir) = std::fs::File::open(parent)
        {
            let _ = dir.sync_all();
        }

        Ok(())
    })();

    if result.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }

    result
}

pub enum StorageRecoveryEvent<'a> {
    CorruptPrimary {
        path: &'a Path,
        error: &'a serde_json::Error,
    },
    RecoveredFromBackup {
        backup_path: &'a Path,
    },
    /// The corrupt primary was moved aside (not overwritten) before the
    /// backup was restored, so the damaged bytes survive for forensics
    /// and any data newer than the backup is not silently destroyed.
    QuarantinedCorruptPrimary {
        path: &'a Path,
        quarantine_path: &'a Path,
    },
    /// Restoring the backup over the primary failed; the in-memory value
    /// came from the backup but the on-disk primary was left as found.
    RestoreFailed {
        path: &'a Path,
        error: &'a std::io::Error,
    },
}

/// Current on-disk session schema version.
///
/// Session files written before versioning existed carry no
/// `schema_version` field; those are version 0 and remain loadable.
/// Bump this when a session field changes meaning incompatibly, and
/// stamp new saves with it (the `Session` struct owns the field).
pub const SESSION_SCHEMA_VERSION: u64 = 1;

/// Reject a session document written by a newer schema than this build
/// understands.
///
/// Without this check, an older build silently loads a newer session
/// (unknown fields are ignored by serde) and then drops those fields
/// on the next save. A missing field is a pre-versioning file and is
/// accepted; a non-integer field is corrupt and is rejected rather
/// than guessed at. Callers loading a session document as JSON should
/// run this before deserializing it into the session type. This is
/// deliberately not folded into [`read_json`]: that helper serves many
/// document types whose `schema_version` values are unrelated.
pub fn check_session_schema_version(document: &serde_json::Value) -> Result<()> {
    match document.get("schema_version") {
        None => Ok(()),
        Some(value) => match value.as_u64() {
            Some(version) if version <= SESSION_SCHEMA_VERSION => Ok(()),
            Some(version) => Err(anyhow::anyhow!(
                "session schema_version {version} is newer than supported version {SESSION_SCHEMA_VERSION}; upgrade before opening this session"
            )),
            None => Err(anyhow::anyhow!(
                "session schema_version is not an unsigned integer: {value}"
            )),
        },
    }
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    read_json_with_recovery_handler(path, log_json_recovery)
}

fn log_json_recovery(event: StorageRecoveryEvent<'_>) {
    match event {
        StorageRecoveryEvent::CorruptPrimary { path, error } => {
            eprintln!(
                "Corrupt JSON at {}, trying backup: {}",
                path.display(),
                error
            );
        }
        StorageRecoveryEvent::RecoveredFromBackup { backup_path: _ } => {
            // No path in the message: recovered documents can be
            // secret-bearing, and logging their paths is flagged as
            // cleartext sensitive logging.
            eprintln!(
                "Recovered from backup (the backup may be older than the corrupt file; recent entries may be missing)"
            );
        }
        StorageRecoveryEvent::QuarantinedCorruptPrimary {
            path,
            quarantine_path,
        } => {
            eprintln!(
                "Quarantined corrupt file {} to {} before restoring its backup",
                path.display(),
                quarantine_path.display()
            );
        }
        StorageRecoveryEvent::RestoreFailed { path, error } => {
            eprintln!(
                "warning: recovered {} from backup in memory but could not restore it on disk: {error}",
                path.display()
            );
        }
    }
}

/// Deserialize large snapshots without retaining the complete encoded file.
/// A projected view can read a backup but must never replace the primary
/// based on validation of only a subset of the fields.
pub fn read_json_streamed<T: DeserializeOwned>(path: &Path, repair: bool) -> Result<T> {
    read_json_recovering(path, log_json_recovery, repair, |source| {
        let file = std::fs::File::open(source)?;
        let reader = std::io::BufReader::with_capacity(128 * 1024, file);
        Ok(serde_json::from_reader(reader))
    })
}

pub fn read_json_with_recovery_handler<T, F>(path: &Path, on_recovery: F) -> Result<T>
where
    T: DeserializeOwned,
    F: FnMut(StorageRecoveryEvent<'_>),
{
    read_json_recovering(path, on_recovery, true, |source| {
        let data = std::fs::read_to_string(source)?;
        Ok(serde_json::from_str(&data))
    })
}

fn read_json_recovering<T>(
    path: &Path,
    mut on_recovery: impl FnMut(StorageRecoveryEvent<'_>),
    repair: bool,
    decode: impl Fn(&Path) -> Result<serde_json::Result<T>>,
) -> Result<T> {
    match decode(path)? {
        Ok(val) => Ok(val),
        // An interrupted device read does not establish file corruption.
        Err(e) if e.is_io() => Err(e.into()),
        Err(e) => {
            // New full-name backup first, legacy stem backup as the
            // migration fallback.
            let bak_path = [backup_path(path), legacy_backup_path(path)]
                .into_iter()
                .find(|candidate| candidate.exists())
                .unwrap_or_else(|| backup_path(path));
            if bak_path.exists() {
                on_recovery(StorageRecoveryEvent::CorruptPrimary { path, error: &e });
                match decode(&bak_path)? {
                    Ok(val) => {
                        on_recovery(StorageRecoveryEvent::RecoveredFromBackup {
                            backup_path: &bak_path,
                        });
                        if repair {
                            repair_primary_from_backup(path, &bak_path, &mut on_recovery);
                        }
                        Ok(val)
                    }
                    Err(bak_err) if bak_err.is_io() => Err(bak_err.into()),
                    Err(bak_err) => Err(anyhow::anyhow!(
                        "Corrupt JSON at {} ({}), backup also corrupt ({})",
                        path.display(),
                        e,
                        bak_err
                    )),
                }
            } else {
                Err(anyhow::anyhow!("Corrupt JSON at {}: {}", path.display(), e))
            }
        }
    }
}

/// Move the corrupt primary aside and atomically restore the backup.
///
/// The old repair copied `.bak` straight over the primary: non-atomic
/// (a crash mid-copy left a torn primary *and* the only good copy was
/// the backup being read), silent, and destructive — whatever partial
/// newer data the corrupt file held was gone, and journal replay over
/// the older snapshot made the gap permanent without a trace. Now the
/// corrupt bytes are quarantined under a timestamped name first, then
/// the backup is staged beside the primary and renamed over it. Any
/// failure leaves the original primary in place and is reported.
fn repair_primary_from_backup(
    path: &Path,
    bak_path: &Path,
    on_recovery: &mut impl FnMut(StorageRecoveryEvent<'_>),
) {
    let quarantine_path = quarantine_path_for(path);
    if let Err(error) = rename_replacing(path, &quarantine_path) {
        on_recovery(StorageRecoveryEvent::RestoreFailed {
            path,
            error: &error,
        });
        return;
    }
    on_recovery(StorageRecoveryEvent::QuarantinedCorruptPrimary {
        path,
        quarantine_path: &quarantine_path,
    });
    if let Err(error) = restore_backup_atomically(bak_path, path) {
        // Put the corrupt primary back rather than leaving no primary
        // at all; the caller still has the recovered value in memory.
        let _ = rename_replacing(&quarantine_path, path);
        on_recovery(StorageRecoveryEvent::RestoreFailed {
            path,
            error: &error,
        });
    }
}

fn quarantine_path_for(path: &Path) -> PathBuf {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let nonce: u64 = rand::random();
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "document".to_string());
    path.with_file_name(format!(
        "{file_name}.corrupt-{secs}-{}-{nonce}",
        std::process::id()
    ))
}

/// Stage the backup's bytes in a sibling temp file and rename over the
/// primary, preserving the backup's permissions (secret files stay
/// owner-only). Never truncates the primary in place.
fn restore_backup_atomically(bak_path: &Path, path: &Path) -> std::io::Result<()> {
    let bytes = std::fs::read(bak_path)?;
    let nonce: u64 = rand::random();
    let tmp_path = path.with_extension(format!("restore.tmp.{}.{nonce}", std::process::id()));
    let staged = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        if let Ok(metadata) = std::fs::metadata(bak_path) {
            let _ = std::fs::set_permissions(&tmp_path, metadata.permissions());
        }
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        rename_replacing(&tmp_path, path)
    })();
    if staged.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    staged
}

/// Fast append of a single JSON value followed by a newline.
/// Intended for append-only journals where per-write fsync is not required.
///
/// The entire line (value + trailing newline) is serialized into one buffer
/// and appended with a single `write_all`. Streaming the serializer straight
/// into the file issued many small writes, so a concurrent reader (or a
/// process killed mid-append) could observe a torn half-line, and two
/// concurrent appenders could interleave fragments. A single `O_APPEND` write
/// of the complete line keeps each journal line intact.
pub fn append_json_line_fast<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        ensure_dir(parent)?;
    }

    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(&line)?;
    Ok(())
}

/// Append one JSONL line to `path`, **without** re-creating the parent
/// directory, and report how many bytes were written.
///
/// The session journal is appended to on every tool result. The directory
/// obviously exists at that point (a snapshot or a prior append created it),
/// so the `create_dir_all` syscall sequence in [`append_json_line_fast`] is
/// pure overhead on the hot path. The caller already knows the byte count it
/// wants to track, so returning it also removes the need to `stat` the file
/// afterwards.
pub fn append_json_line_fast_no_dir<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<u64> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(&line)?;
    Ok(line.len() as u64)
}

#[cfg(test)]
#[test]
fn session_schema_version_check_accepts_legacy_and_current_rejects_newer() {
    // Pre-versioning files have no field.
    assert!(check_session_schema_version(&serde_json::json!({"id": "a"})).is_ok());
    assert!(
        check_session_schema_version(
            &serde_json::json!({"schema_version": SESSION_SCHEMA_VERSION})
        )
        .is_ok()
    );
    assert!(
        check_session_schema_version(
            &serde_json::json!({"schema_version": SESSION_SCHEMA_VERSION + 1})
        )
        .is_err()
    );
    assert!(check_session_schema_version(&serde_json::json!({"schema_version": "1"})).is_err());
    assert!(check_session_schema_version(&serde_json::json!({"schema_version": -1})).is_err());
}

#[cfg(test)]
#[test]
fn streamed_recovery_repairs_only_after_a_full_load() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.json");
    let backup = path.with_extension("bak");
    let original = vec!["line\n\u{754c}".repeat(40_000), "end".to_string()];
    let bytes = serde_json::to_vec(&original).unwrap();
    std::fs::write(&backup, &bytes).unwrap();
    let partial = &bytes[..bytes.len() - 1];
    std::fs::write(&path, partial).unwrap();

    let preview: Vec<String> = read_json_streamed(&path, false).unwrap();
    assert_eq!(preview, original);
    assert_eq!(std::fs::read(&path).unwrap(), partial);

    let restored: Vec<String> = read_json_streamed(&path, true).unwrap();
    assert_eq!(restored, original);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(std::fs::read(&backup).unwrap(), bytes);
}

#[cfg(test)]
#[test]
fn recovery_quarantines_corrupt_primary_and_restores_backup_atomically() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.json");
    let backup = path.with_extension("bak");
    std::fs::write(&backup, "\"good\"").unwrap();
    std::fs::write(&path, "{corrupt newer data").unwrap();

    let restored: String = read_json(&path).unwrap();
    assert_eq!(restored, "good");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "\"good\"");
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), "\"good\"");
    // The corrupt bytes survive under a quarantine name, not overwritten.
    let quarantined: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_name().to_string_lossy().contains(".corrupt-"))
        .collect();
    assert_eq!(quarantined.len(), 1);
    assert_eq!(
        std::fs::read_to_string(quarantined[0].path()).unwrap(),
        "{corrupt newer data"
    );
}

#[cfg(test)]
#[test]
fn remove_file_and_backup_leaves_no_credential_behind() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    write_json_secret(&path, &"first").unwrap();
    write_json_secret(&path, &"second").unwrap();
    assert!(backup_path(&path).exists());
    remove_file_and_backup(&path).unwrap();
    assert!(!path.exists());
    assert!(!backup_path(&path).exists());
    assert!(!legacy_backup_path(&path).exists());
    // Idempotent: a second logout is not an error.
    remove_file_and_backup(&path).unwrap();
}

#[cfg(test)]
#[test]
fn interrupted_snapshot_read_does_not_replace_primary_or_consult_backup() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.json");
    std::fs::write(&path, "42").unwrap();
    std::fs::write(path.with_extension("bak"), "1").unwrap();
    let result = read_json_recovering::<u32>(
        &path,
        |_| panic!("unexpected recovery"),
        true,
        |_| {
            Ok(Err(serde_json::Error::io(std::io::Error::other(
                "interrupted read",
            ))))
        },
    );
    assert!(result.is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "42");
}

#[cfg(test)]
#[test]
fn streamed_snapshot_preserves_primary_on_late_serialization_failure() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.json");
    let original = "saved".repeat(32_768);
    write_json_fast(&path, &original).unwrap();
    let invalid_keys = std::collections::BTreeMap::from([((1, 2), "invalid")]);
    // Force the first field through the buffer before the bad map key.
    assert!(write_json_fast(&path, &("pending".repeat(32_768), invalid_keys)).is_err());
    assert_eq!(
        std::fs::read(&path).unwrap(),
        serde_json::to_vec(&original).unwrap()
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[cfg(test)]
#[test]
fn atomic_replacement_keeps_the_previous_document_as_backup() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.json");
    write_json(&path, &"first").unwrap();
    write_json(&path, &"second").unwrap();
    write_json(&path, &"third").unwrap();
    assert_eq!(read_json::<String>(&path).unwrap(), "third");
    assert_eq!(read_json::<String>(&backup_path(&path)).unwrap(), "second");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[cfg(test)]
#[test]
fn atomic_replacement_cleans_up_when_backup_already_links_to_primary() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.json");
    let backup = backup_path(&path);
    write_json(&path, &"first").unwrap();
    std::fs::hard_link(&path, &backup).unwrap();
    write_json(&path, &"second").unwrap();
    assert_eq!(read_json::<String>(&path).unwrap(), "second");
    assert_eq!(read_json::<String>(&backup).unwrap(), "first");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[cfg(all(test, windows))]
mod windows_hardening_tests {
    use super::*;

    #[test]
    fn first_path_starts_one_worker_and_repeated_paths_are_coalesced() {
        let mut state = SecretHardenState::default();
        let now = Instant::now();
        let directory = Path::new(r"C:\Users\test\.alphacode");
        let file = directory.join("auth.json");

        assert!(state.enqueue(directory, true, now));
        assert!(!state.enqueue(directory, true, now));
        assert!(!state.enqueue(&file, false, now));
        assert!(state.worker_running);
        assert_eq!(state.pending_directories.len(), 1);
        assert_eq!(state.pending_files.len(), 1);
    }

    #[test]
    fn recently_attempted_paths_are_not_requeued() {
        let mut state = SecretHardenState::default();
        let attempted_at = Instant::now();
        let file = PathBuf::from(r"C:\Users\test\.alphacode\auth.json");
        state
            .files
            .insert(file.clone(), SecretHardenAttempt::Succeeded(attempted_at));

        assert!(!state.enqueue(&file, false, attempted_at));
        assert!(!state.worker_running);
        assert!(state.pending_files.is_empty());
    }

    #[test]
    fn failed_paths_retry_after_shorter_backoff() {
        let mut state = SecretHardenState::default();
        let attempted_at = Instant::now();
        let file = PathBuf::from(r"C:\Users\test\.alphacode\auth.json");
        state
            .files
            .insert(file.clone(), SecretHardenAttempt::Failed(attempted_at));

        assert!(!state.enqueue(&file, false, attempted_at));
        let retry_at = attempted_at + SECRET_HARDEN_FAILURE_BACKOFF;
        assert!(state.enqueue(&file, false, retry_at));
    }

    #[test]
    fn in_flight_paths_are_not_requeued() {
        let mut state = SecretHardenState::default();
        let now = Instant::now();
        let file = PathBuf::from(r"C:\Users\test\.alphacode\auth.json");
        state
            .files
            .insert(file.clone(), SecretHardenAttempt::InFlight);

        assert!(!state.enqueue(&file, false, now));
        assert!(state.pending_files.is_empty());
    }
}

#[cfg(test)]
mod env_file_tests {
    use super::*;

    #[test]
    fn env_upsert_rejects_key_and_value_injection() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.env");

        assert!(upsert_env_file_value(&path, "SAFE_KEY", Some("safe-value")).is_ok());
        assert_eq!(
            std::fs::read_to_string(&path).expect("saved env"),
            "SAFE_KEY=safe-value\n"
        );
        assert!(upsert_env_file_value(&path, "SAFE_KEY\nINJECTED", Some("x")).is_err());
        assert!(upsert_env_file_value(&path, "SAFE_KEY", Some("x\nINJECTED=y")).is_err());
        assert!(upsert_env_file_value(&path, "BAD=KEY", Some("x")).is_err());
        assert_eq!(
            std::fs::read_to_string(&path).expect("unchanged env"),
            "SAFE_KEY=safe-value\n"
        );
    }

    #[test]
    fn env_upsert_read_error_aborts_instead_of_clobbering() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.env");
        // Invalid UTF-8 stands in for any non-NotFound read failure
        // (AV lock, permission error): the file must survive untouched.
        let original: &[u8] = b"OTHER_KEY=keep-me\n\xff\xfe binary junk\n";
        std::fs::write(&path, original).expect("seed env");
        assert!(upsert_env_file_value(&path, "SAFE_KEY", Some("x")).is_err());
        assert_eq!(std::fs::read(&path).expect("read back"), original);
    }

    #[test]
    fn env_removal_prunes_the_secret_backup() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.env");
        upsert_env_file_value(&path, "API_KEY", Some("secret-value")).unwrap();
        upsert_env_file_value(&path, "OTHER", Some("keep")).unwrap();
        // The second write staged a .bak containing the secret.
        assert!(
            std::fs::read_to_string(backup_path(&path))
                .unwrap()
                .contains("secret-value")
        );
        upsert_env_file_value(&path, "API_KEY", None).unwrap();
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(!content.contains("secret-value"), "{content}");
        assert!(content.contains("OTHER=keep"), "{content}");
        assert!(
            !backup_path(&path).exists(),
            "logout must not leave the secret in .bak"
        );
    }
}

#[cfg(test)]
#[test]
fn alphacode_home_empty_is_ignored_and_relative_is_absolutized() {
    assert_eq!(resolve_alphacode_home(None), None);
    assert_eq!(resolve_alphacode_home(Some("")), None);
    assert_eq!(resolve_alphacode_home(Some("   ")), None);
    let relative = resolve_alphacode_home(Some("relative-home")).unwrap();
    assert!(relative.is_absolute(), "{relative:?}");
    assert!(relative.ends_with("relative-home"));
    let absolute = resolve_alphacode_home(Some("/tmp/some-home")).unwrap();
    #[cfg(unix)]
    assert_eq!(absolute, PathBuf::from("/tmp/some-home"));
    #[cfg(not(unix))]
    {
        assert!(absolute.is_absolute(), "{absolute:?}");
        assert!(absolute.ends_with("some-home"), "{absolute:?}");
    }
}

#[cfg(test)]
#[test]
fn backup_names_do_not_collide_across_extensions() {
    let dir = tempfile::tempdir().unwrap();
    let env_path = dir.path().join("anthropic.env");
    let json_path = dir.path().join("anthropic.json");
    assert_ne!(backup_path(&env_path), backup_path(&json_path));
    write_json_secret(&json_path, &"first").unwrap();
    write_json_secret(&json_path, &"second").unwrap();
    assert_eq!(
        read_json::<String>(&backup_path(&json_path)).unwrap(),
        "first"
    );
    // Legacy stem backup is pruned too (logout must leave no credential).
    std::fs::write(legacy_backup_path(&json_path), "\"legacy\"").unwrap();
    prune_backup(&json_path).unwrap();
    assert!(!backup_path(&json_path).exists());
    assert!(!legacy_backup_path(&json_path).exists());
}

#[cfg(all(test, unix))]
#[test]
fn ensure_dir_tightens_preexisting_loose_directory() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let loose = dir.path().join("logs");
    std::fs::create_dir_all(&loose).unwrap();
    std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o777)).unwrap();
    ensure_dir(&loose).unwrap();
    let mode = std::fs::metadata(&loose).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700, "pre-existing dir must be tightened");
}

#[cfg(all(test, unix))]
#[test]
fn write_json_fast_secret_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("engagements").join("state.json");
    write_json_fast_secret(&path, &serde_json::json!({"h": "secret"})).unwrap();
    write_json_fast_secret(&path, &serde_json::json!({"h": "secret2"})).unwrap();
    for candidate in [&path, &backup_path(&path)] {
        let mode = std::fs::metadata(candidate).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{candidate:?} must be owner-only");
    }
    let dir_mode = std::fs::metadata(path.parent().unwrap())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700);
}

#[cfg(test)]
mod depth_tests;
