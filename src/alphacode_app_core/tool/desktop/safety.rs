//! Safety system for desktop control operations.
//!
//! Provides:
//! * Bounded action waits and emergency stop checks
//! * Input-state cleanup on failure (release held keys/buttons)
//! * Emergency stop capability
//! * Retry limits

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::time::Duration;

/// Global emergency stop flag. When set, all desktop operations abort immediately.
static EMERGENCY_STOP: AtomicBool = AtomicBool::new(false);
static ACTIVE_ACTIONS: AtomicUsize = AtomicUsize::new(0);
const MAX_ACTIVE_ACTIONS: usize = 1;
static ACTIVE_READS: AtomicUsize = AtomicUsize::new(0);
const MAX_ACTIVE_READS: usize = 4;
thread_local! {
    static ACTION_CANCEL_SIGNAL: RefCell<Option<crate::alphacode_agent_runtime::InterruptSignal>> = const { RefCell::new(None) };
}

/// Register the current tool call's interrupt signal while its native work is
/// in flight. The desktop safety loops poll these signals because the native
/// accessibility calls themselves are synchronous and cannot be aborted.
pub(super) struct ActionCancellationRegistration {
    previous: Option<crate::alphacode_agent_runtime::InterruptSignal>,
}

impl Drop for ActionCancellationRegistration {
    fn drop(&mut self) {
        ACTION_CANCEL_SIGNAL.with(|active| {
            active.replace(self.previous.take());
        });
    }
}

pub(super) fn register_action_cancellation(
    signal: Option<crate::alphacode_agent_runtime::InterruptSignal>,
) -> ActionCancellationRegistration {
    let previous = ACTION_CANCEL_SIGNAL.with(|active| active.replace(signal));
    ActionCancellationRegistration { previous }
}

fn action_cancelled() -> bool {
    ACTION_CANCEL_SIGNAL.with(|active| {
        active
            .borrow()
            .as_ref()
            .is_some_and(crate::alphacode_agent_runtime::InterruptSignal::is_set)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopMode {
    DryRun = 0,
    Background = 1,
    Drive = 2,
    Guide = 3,
}

/// Start in background mode: semantic controls are available without sending
/// global keystrokes or moving the user's pointer.
static DESKTOP_MODE: AtomicU8 = AtomicU8::new(DesktopMode::Background as u8);

pub fn desktop_mode() -> DesktopMode {
    // Read the tiny persisted setting on every action so a provider-owned MCP
    // worker sees mode changes and resumes performed in the GUI process.
    if let Some(mode) = stored_desktop_mode() {
        DESKTOP_MODE.store(mode as u8, Ordering::SeqCst);
    }
    match DESKTOP_MODE.load(Ordering::SeqCst) {
        0 => DesktopMode::DryRun,
        2 => DesktopMode::Drive,
        3 => DesktopMode::Guide,
        _ => DesktopMode::Background,
    }
}

pub fn set_desktop_mode(mode: DesktopMode) -> anyhow::Result<()> {
    let path = crate::alphacode_base::storage::app_config_dir()?.join("desktop_mode.json");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let value = match mode {
        DesktopMode::DryRun => "dry_run",
        DesktopMode::Background => "background",
        DesktopMode::Drive => "drive",
        DesktopMode::Guide => "guide",
    };
    crate::alphacode_storage::write_bytes(&path, format!("\"{value}\"\n").as_bytes())?;
    DESKTOP_MODE.store(mode as u8, Ordering::SeqCst);
    Ok(())
}

fn stored_desktop_mode() -> Option<DesktopMode> {
    let path = crate::alphacode_base::storage::app_config_dir()
        .ok()?
        .join("desktop_mode.json");
    let value = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str::<String>(&value).ok()?.as_str() {
        "dry_run" => Some(DesktopMode::DryRun),
        "background" => Some(DesktopMode::Background),
        "drive" => Some(DesktopMode::Drive),
        "guide" => Some(DesktopMode::Guide),
        _ => None,
    }
}

/// Maximum number of retries for transient failures.
#[allow(dead_code)]
pub const MAX_RETRIES: usize = 2;

/// Maximum action duration (hard cap).
pub const MAX_ACTION_DURATION: Duration = Duration::from_secs(30);

/// Set the emergency stop flag.
#[allow(dead_code)]
pub fn emergency_stop() {
    EMERGENCY_STOP.store(true, Ordering::SeqCst);
    if let Some(path) = emergency_stop_path() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = crate::alphacode_storage::write_bytes(&path, b"stopped\n");
    }
    // Also release any held input state
    release_all_input();
}

/// Clear the emergency stop flag.
#[allow(dead_code)]
pub fn clear_emergency_stop() {
    EMERGENCY_STOP.store(false, Ordering::SeqCst);
    if let Some(path) = emergency_stop_path() {
        let _ = std::fs::remove_file(path);
    }
}

/// Check if emergency stop is active.
pub fn is_emergency_stopped() -> bool {
    EMERGENCY_STOP.load(Ordering::SeqCst) || emergency_stop_path().is_some_and(|path| path.exists())
}

/// Shared marker lets desktop workers launched by a provider CLI observe the
/// GUI process's emergency stop without a platform-specific IPC channel.
fn emergency_stop_path() -> Option<std::path::PathBuf> {
    crate::alphacode_base::storage::app_config_dir()
        .ok()
        .map(|directory| directory.join("desktop_emergency_stop"))
}

/// Execute a closure with a bounded wait, user cancellation, and emergency-stop checks.
///
/// Returns `Err` if:
/// * The operation exceeds `timeout`
/// * The active tool call is cancelled
/// * Emergency stop is active
/// * The operation itself fails
///
/// A synchronous native operation cannot be forcibly cancelled safely. If it
/// outlives the wait, its worker is detached; the active-action slot prevents
/// another desktop action from racing it until it exits.
pub fn with_timeout<F, T>(timeout: Duration, f: F) -> anyhow::Result<T>
where
    F: FnOnce() -> anyhow::Result<T> + Send + 'static,
    T: Send + 'static,
{
    // Clamp to maximum
    let effective_timeout = timeout.min(MAX_ACTION_DURATION);
    anyhow::ensure!(
        !effective_timeout.is_zero(),
        "Timeout: Desktop action has no time remaining."
    );

    // Check emergency stop before starting
    if is_emergency_stopped() {
        anyhow::bail!(
            "EmergencyStop: desktop control is stopped. Use desktop action='control' with stop_control='resume' to continue."
        );
    }
    anyhow::ensure!(
        !action_cancelled(),
        "Cancelled: Desktop action stopped by the user."
    );

    anyhow::ensure!(
        ACTIVE_ACTIONS
            .compare_exchange(0, MAX_ACTIVE_ACTIONS, Ordering::AcqRel, Ordering::Acquire)
            .is_ok(),
        "A desktop action is still running after its wait expired; retry after it finishes."
    );

    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let wait_expired = std::sync::Arc::new(AtomicBool::new(false));
    let worker_wait_expired = std::sync::Arc::clone(&wait_expired);
    let spawn = std::thread::Builder::new()
        .name("desktop-action".to_string())
        .spawn(move || {
            struct ActionSlot;
            impl Drop for ActionSlot {
                fn drop(&mut self) {
                    ACTIVE_ACTIONS.store(0, Ordering::Release);
                }
            }
            let _slot = ActionSlot;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Desktop action panicked.")));
            // A synchronous native call cannot be stopped mid-flight. If its
            // caller timed out, was cancelled, or emergency-stopped, clean up
            // held input once the in-flight call finally returns as well as on
            // the caller side.
            if worker_wait_expired.load(Ordering::Acquire) || is_emergency_stopped() {
                release_all_input();
            }
            let _ = sender.send(result);
        });
    if let Err(error) = spawn {
        ACTIVE_ACTIONS.store(0, Ordering::Release);
        return Err(error.into());
    }

    let start = std::time::Instant::now();
    let result = loop {
        if start.elapsed() >= effective_timeout {
            wait_expired.store(true, Ordering::Release);
            break Err(anyhow::anyhow!(
                "Timeout: Desktop action exceeded {:.1}s while a native call may still be finishing. Inspect the desktop before retrying; another action is blocked until this call exits.",
                effective_timeout.as_secs_f64()
            ));
        }

        if is_emergency_stopped() {
            wait_expired.store(true, Ordering::Release);
            break Err(anyhow::anyhow!(
                "EmergencyStop: Desktop control is stopped. An in-flight native call may still be finishing; inspect the desktop before resuming."
            ));
        }

        if action_cancelled() {
            wait_expired.store(true, Ordering::Release);
            break Err(anyhow::anyhow!(
                "Cancelled: Desktop action stopped by the user. An in-flight native call may still be finishing."
            ));
        }

        let remaining = effective_timeout.saturating_sub(start.elapsed());
        match receiver.recv_timeout(remaining.min(Duration::from_millis(50))) {
            Ok(result) => break result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                break Err(anyhow::anyhow!(
                    "Desktop action worker exited without a result."
                ));
            }
        }
    };

    // On failure, ensure input state is clean
    if result.is_err() {
        release_all_input();
    }

    result
}

/// Bound the caller's wait for a read-only desktop query. A detached worker
/// may finish after timeout because it cannot mutate the desktop; a small
/// process-wide cap prevents stuck native reads from creating unbounded threads.
pub fn with_read_timeout<F, T>(timeout: Duration, f: F) -> anyhow::Result<T>
where
    F: FnOnce() -> anyhow::Result<T> + Send + 'static,
    T: Send + 'static,
{
    let effective_timeout = timeout.min(MAX_ACTION_DURATION);
    anyhow::ensure!(
        !effective_timeout.is_zero(),
        "Timeout: Desktop read has no time remaining."
    );
    anyhow::ensure!(
        !action_cancelled(),
        "Cancelled: Desktop read stopped by the user."
    );

    let mut active = ACTIVE_READS.load(Ordering::Acquire);
    loop {
        if active >= MAX_ACTIVE_READS {
            anyhow::bail!(
                "Desktop read capacity is full; retry after an outstanding query finishes."
            );
        }
        match ACTIVE_READS.compare_exchange_weak(
            active,
            active + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => break,
            Err(current) => active = current,
        }
    }

    struct ReadSlot;
    impl Drop for ReadSlot {
        fn drop(&mut self) {
            ACTIVE_READS.fetch_sub(1, Ordering::AcqRel);
        }
    }

    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    if let Err(error) = std::thread::Builder::new()
        .name("desktop-read".to_string())
        .spawn(move || {
            let _slot = ReadSlot;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Desktop read worker panicked.")));
            let _ = sender.send(result);
        })
    {
        ACTIVE_READS.fetch_sub(1, Ordering::AcqRel);
        return Err(error.into());
    }

    let deadline = std::time::Instant::now() + effective_timeout;
    loop {
        if action_cancelled() {
            anyhow::bail!("Cancelled: Desktop read stopped by the user.");
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            anyhow::bail!(
                "Timeout: Desktop read exceeded {:.1}s limit.",
                effective_timeout.as_secs_f64()
            );
        }
        match receiver.recv_timeout(remaining.min(Duration::from_millis(50))) {
            Ok(result) => return result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                anyhow::bail!("Desktop read worker exited without a result.");
            }
        }
    }
}

/// Release all held input state (keys, mouse buttons).
///
/// This is called on error/cancellation to prevent the agent from leaving
/// modifier keys or mouse buttons artificially held.
fn release_all_input() {
    if let Ok(sim) = xa11y::input_sim() {
        // Release common modifier keys (best-effort, ignore errors)
        let _ = sim.keyboard().up(xa11y::Key::Ctrl);
        let _ = sim.keyboard().up(xa11y::Key::Shift);
        let _ = sim.keyboard().up(xa11y::Key::Alt);
        let _ = sim.keyboard().up(xa11y::Key::Meta);

        // Release mouse buttons (best-effort)
        let _ = sim.mouse().up(xa11y::MouseButton::Left);
        let _ = sim.mouse().up(xa11y::MouseButton::Right);
        let _ = sim.mouse().up(xa11y::MouseButton::Middle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static TIMEOUT_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn timeout_returns_error() {
        let _guard = TIMEOUT_TEST_LOCK.lock().unwrap();
        clear_emergency_stop();
        let result = with_timeout(Duration::from_millis(100), || {
            std::thread::sleep(Duration::from_secs(10));
            Ok(())
        });
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Timeout"));
    }

    #[test]
    fn successful_operation_passes_through() {
        let _guard = TIMEOUT_TEST_LOCK.lock().unwrap();
        clear_emergency_stop();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let result = loop {
            let result = with_timeout(Duration::from_secs(5), || Ok(42));
            let still_running = result.as_ref().err().is_some_and(|error| {
                error
                    .to_string()
                    .contains("A desktop action is still running")
            });
            if !still_running || std::time::Instant::now() >= deadline {
                break result;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(result.unwrap(), 42);
    }

    #[test]
    fn max_retries_constant_is_sane() {
        const _: () = assert!(MAX_RETRIES > 0, "MAX_RETRIES must be positive");
        const _: () = assert!(MAX_RETRIES <= 5, "MAX_RETRIES must be at most 5");
    }
}
