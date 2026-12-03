use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

/// Env marker that turns the raw serve loop into a client-spawned daemon with
/// an owner and a bounded lifetime. Set by the spawning client.
pub const TEMPORARY_SERVER_ENV_KEY: &str = "ALPHACODE_TEMP_SERVER";
const SERVER_SCOPE_ENV: &str = "ALPHACODE_SERVER_SCOPE";
const OWNER_PID_ENV: &str = "ALPHACODE_SERVER_OWNER_PID";
const TEMP_IDLE_SECS_ENV: &str = "ALPHACODE_TEMP_SERVER_IDLE_SECS";
const DEFAULT_TEMP_IDLE_SECS: u64 = 30 * 60;
const TEMP_SERVER_EXIT_CODE: i32 = super::EXIT_IDLE_TIMEOUT;

/// How long a client-spawned server keeps running after the process that
/// spawned it exits. The owner can vanish by closing a terminal window,
/// quitting the GUI, or being killed from Task Manager; the server is a
/// detached background child of a process the user believes is gone, so it
/// must not linger once no clients remain. Ten seconds after detection leaves
/// room to hand a session to a replacement client without interrupting other
/// clients that have adopted the server.
pub(crate) const OWNER_EXIT_GRACE_SECS: u64 = 10;

fn owner_exit_should_shutdown(
    since: Instant,
    now: Instant,
    clients: usize,
    grace_secs: u64,
) -> bool {
    clients == 0 && now.saturating_duration_since(since) >= Duration::from_secs(grace_secs)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct TemporaryServerPolicy {
    pub(crate) owner_pid: Option<u32>,
    pub(crate) idle_timeout_secs: u64,
    /// Grace period after `owner_pid` exits before the server shuts down.
    pub(crate) owner_exit_grace_secs: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct TemporaryServerMetadata {
    schema_version: u32,
    scope: String,
    pid: u32,
    ppid: Option<u32>,
    owner_pid: Option<u32>,
    started_at: String,
    socket_path: String,
    debug_socket_path: String,
    idle_timeout_secs: u64,
    argv: Vec<String>,
}

pub fn configure_temporary_server(owner_pid: Option<u32>, idle_timeout_secs: Option<u64>) {
    crate::alphacode_core::env::set_var(TEMPORARY_SERVER_ENV_KEY, "1");
    crate::alphacode_core::env::set_var(SERVER_SCOPE_ENV, "temporary");
    if let Some(owner_pid) = owner_pid {
        crate::alphacode_core::env::set_var(OWNER_PID_ENV, owner_pid.to_string());
    }
    if let Some(idle_timeout_secs) = idle_timeout_secs {
        crate::alphacode_core::env::set_var(TEMP_IDLE_SECS_ENV, idle_timeout_secs.to_string());
    }
}

pub(crate) fn temporary_server_policy_from_env() -> Option<TemporaryServerPolicy> {
    // Only a client-spawned daemon passes the marker (see `spawn_server`).
    // `alphacode serve` typed by hand stays a plain server with the normal
    // idle monitor: its lifetime is the user's business.
    if !temporary_server_env_enabled() {
        return None;
    }
    let inherited_owner = std::env::var(OWNER_PID_ENV)
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|pid| *pid > 0);
    // `spawn_server` always passes `--owner-pid`. Fall back to the live parent
    // only for a marked server that was started without it, so a marked daemon
    // can never end up with no owner and outlive its client.
    let owner_pid = inherited_owner.or_else(crate::platform::parent_process_id);
    let idle_timeout_secs = std::env::var(TEMP_IDLE_SECS_ENV)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_TEMP_IDLE_SECS);
    Some(TemporaryServerPolicy {
        owner_pid,
        idle_timeout_secs,
        owner_exit_grace_secs: OWNER_EXIT_GRACE_SECS,
    })
}

fn temporary_server_env_enabled() -> bool {
    env_truthy(TEMPORARY_SERVER_ENV_KEY)
        || std::env::var(SERVER_SCOPE_ENV)
            .ok()
            .map(|value| value.eq_ignore_ascii_case("temporary"))
            .unwrap_or(false)
}

fn env_truthy(name: &str) -> bool {
    std::env::var(name)
        .ok()
        .map(|value| matches!(value.as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false)
}

pub(crate) fn metadata_path(socket_path: &Path) -> PathBuf {
    let filename = socket_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("alphacode.sock");
    socket_path.with_file_name(format!("{filename}.server.json"))
}

pub(crate) fn write_temporary_metadata(
    socket_path: &Path,
    debug_socket_path: &Path,
    policy: &TemporaryServerPolicy,
) -> Option<PathBuf> {
    let path = metadata_path(socket_path);
    let metadata = TemporaryServerMetadata {
        schema_version: 1,
        scope: "temporary".to_string(),
        pid: std::process::id(),
        ppid: parent_pid(),
        owner_pid: policy.owner_pid,
        started_at: chrono::Utc::now().to_rfc3339(),
        socket_path: socket_path.display().to_string(),
        debug_socket_path: debug_socket_path.display().to_string(),
        idle_timeout_secs: policy.idle_timeout_secs,
        argv: std::env::args().collect(),
    };

    if let Some(parent) = path.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        crate::logging::warn(&format!(
            "Failed to create temporary server metadata directory {}: {}",
            parent.display(),
            error
        ));
        return None;
    }

    match serde_json::to_vec_pretty(&metadata)
        .ok()
        .and_then(|bytes| std::fs::write(&path, bytes).ok().map(|_| ()))
    {
        Some(()) => Some(path),
        None => {
            crate::logging::warn(&format!(
                "Failed to write temporary server metadata {}",
                path.display()
            ));
            None
        }
    }
}

pub(crate) fn cleanup_temporary_metadata(socket_path: &Path) {
    let _ = std::fs::remove_file(metadata_path(socket_path));
}

pub(crate) fn spawn_temporary_lifecycle_monitor(
    client_count: Arc<RwLock<usize>>,
    socket_path: PathBuf,
    debug_socket_path: PathBuf,
    server_name: String,
    policy: TemporaryServerPolicy,
) {
    tokio::spawn(async move {
        let mut idle_since: Option<Instant> = None;
        let mut owner_gone_since: Option<Instant> = None;
        let mut check_interval = tokio::time::interval(Duration::from_secs(10));

        loop {
            check_interval.tick().await;
            let count = *client_count.read().await;

            // A client-spawned server must not outlive the process that started
            // it. Closing a terminal, quitting the GUI, or killing the client
            // from Task Manager all leave this daemon behind; it is invisible
            // and the user expects it gone. Shut down once the owner has been
            // gone for the grace period, so a quick restart can still reuse the
            // running server instead of racing a death. Other attached clients
            // may have adopted the shared server; never interrupt their work.
            let owner_gone = policy.owner_pid.is_some_and(|owner_pid| {
                owner_pid != std::process::id() && !process_alive(owner_pid)
            });
            if owner_gone {
                match owner_gone_since {
                    None => {
                        owner_gone_since = Some(Instant::now());
                        crate::logging::info(&format!(
                            "Temporary server owner pid {} exited. Cleanup eligible after {} seconds when no clients remain.",
                            policy.owner_pid.unwrap_or_default(),
                            policy.owner_exit_grace_secs
                        ));
                    }
                    Some(since)
                        if owner_exit_should_shutdown(
                            since,
                            Instant::now(),
                            count,
                            policy.owner_exit_grace_secs,
                        ) =>
                    {
                        crate::logging::info(&format!(
                            "Temporary server owner has been gone for {} seconds. Shutting down.",
                            since.elapsed().as_secs()
                        ));
                        shutdown_temporary_server(&server_name, &socket_path, &debug_socket_path)
                            .await;
                    }
                    Some(_) => {}
                }
            } else if owner_gone_since.take().is_some() {
                crate::logging::info(
                    "Temporary server owner is alive again. Owner-exit shutdown cancelled.",
                );
            }

            if count == 0 {
                if idle_since.is_none() {
                    idle_since = Some(Instant::now());
                    crate::logging::info(&format!(
                        "Temporary server has no clients. It will exit after {} seconds idle.",
                        policy.idle_timeout_secs
                    ));
                }

                if let Some(since) = idle_since
                    && since.elapsed().as_secs() >= policy.idle_timeout_secs
                {
                    crate::logging::info(&format!(
                        "Temporary server idle for {} seconds. Shutting down.",
                        since.elapsed().as_secs()
                    ));
                    shutdown_temporary_server(&server_name, &socket_path, &debug_socket_path).await;
                }
            } else {
                if idle_since.is_some() {
                    crate::logging::info(
                        "Temporary server client connected. Idle timer cancelled.",
                    );
                }
                idle_since = None;
            }
        }
    });
}

async fn shutdown_temporary_server(
    server_name: &str,
    socket_path: &Path,
    debug_socket_path: &Path,
) -> ! {
    let _ = crate::registry::unregister_server(server_name).await;
    crate::transport::remove_socket(socket_path);
    crate::transport::remove_socket(debug_socket_path);
    cleanup_temporary_metadata(socket_path);
    std::process::exit(TEMP_SERVER_EXIT_CODE);
}

#[cfg(unix)]
fn parent_pid() -> Option<u32> {
    let ppid = unsafe { libc::getppid() };
    (ppid > 0).then_some(ppid as u32)
}

#[cfg(not(unix))]
fn parent_pid() -> Option<u32> {
    None
}

/// Liveness probe for an owner pid, on every platform.
///
/// The previous non-Unix stub returned `true` unconditionally, so the
/// owner-exit shutdown never fired on Windows — the exact case where the
/// daemon is detached and has no console tying its lifetime to the user's.
pub(crate) fn process_alive(pid: u32) -> bool {
    crate::platform::is_process_running(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct EnvGuard {
        _lock: crate::storage::TestEnvGuard,
        entries: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }

    impl EnvGuard {
        fn capture(names: &[&'static str]) -> Self {
            // Shared process-wide lock: env vars are global, so a private
            // mutex here would race every other env-mutating test (issue #593).
            let _lock = crate::storage::lock_test_env();
            let entries = names
                .iter()
                .map(|name| (*name, std::env::var_os(name)))
                .collect();
            Self { _lock, entries }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (name, value) in &self.entries {
                if let Some(value) = value {
                    crate::alphacode_core::env::set_var(name, value);
                } else {
                    crate::alphacode_core::env::remove_var(name);
                }
            }
        }
    }

    #[test]
    fn temporary_policy_requires_explicit_marker() {
        let _guard =
            EnvGuard::capture(&[TEMPORARY_SERVER_ENV_KEY, SERVER_SCOPE_ENV, OWNER_PID_ENV]);
        crate::alphacode_core::env::remove_var(TEMPORARY_SERVER_ENV_KEY);
        crate::alphacode_core::env::remove_var(SERVER_SCOPE_ENV);
        crate::alphacode_core::env::set_var(OWNER_PID_ENV, "123");

        assert_eq!(temporary_server_policy_from_env(), None);
    }

    #[test]
    fn temporary_policy_reads_owner_and_timeout() {
        let _guard = EnvGuard::capture(&[
            TEMPORARY_SERVER_ENV_KEY,
            SERVER_SCOPE_ENV,
            OWNER_PID_ENV,
            TEMP_IDLE_SECS_ENV,
        ]);
        crate::alphacode_core::env::set_var(SERVER_SCOPE_ENV, "temporary");
        crate::alphacode_core::env::set_var(OWNER_PID_ENV, "123");
        crate::alphacode_core::env::set_var(TEMP_IDLE_SECS_ENV, "42");

        assert_eq!(
            temporary_server_policy_from_env(),
            Some(TemporaryServerPolicy {
                owner_pid: Some(123),
                idle_timeout_secs: 42,
                owner_exit_grace_secs: OWNER_EXIT_GRACE_SECS,
            })
        );
    }

    #[test]
    fn owner_exit_cleanup_preserves_attached_clients_and_honors_grace() {
        let since = Instant::now();
        let deadline = since + Duration::from_secs(OWNER_EXIT_GRACE_SECS);
        assert!(!owner_exit_should_shutdown(
            since,
            since,
            0,
            OWNER_EXIT_GRACE_SECS
        ));
        assert!(!owner_exit_should_shutdown(
            since,
            deadline,
            1,
            OWNER_EXIT_GRACE_SECS
        ));
        assert!(!owner_exit_should_shutdown(
            since,
            deadline + Duration::from_secs(60),
            2,
            OWNER_EXIT_GRACE_SECS
        ));
        assert!(owner_exit_should_shutdown(
            since,
            deadline,
            0,
            OWNER_EXIT_GRACE_SECS
        ));
    }

    #[test]
    fn temporary_metadata_path_is_socket_scoped() {
        assert_eq!(
            metadata_path(Path::new("/tmp/example/alphacode.sock")),
            PathBuf::from("/tmp/example/alphacode.sock.server.json")
        );
    }

    #[cfg(unix)]
    #[test]
    fn current_process_is_alive() {
        assert!(process_alive(std::process::id()));
        assert!(!process_alive(0));
    }
}
