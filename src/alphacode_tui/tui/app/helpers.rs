#![cfg_attr(test, allow(clippy::items_after_test_module))]

mod clipboard_helper;
pub(crate) mod model_names;

use crate::alphacode_tui::todo::TodoItem;
use crate::alphacode_tui::tui::info_widget::{AmbientWidgetData, GitInfo, MemoryInfo};
use crate::alphacode_tui::tui::session_picker::ResumeTarget;
use crossterm::event::{KeyCode, KeyModifiers};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

// Shared with the CLI/server resume path so the TUI window title cannot drift
// from it. This module used to define a private copy which had already
// diverged (it took the socket path through a different module and emitted a
// second, lowercase product name in the fallback label).
use crate::alphacode_app_core::session_launch::resumed_window_title;

type AmbientInfoCacheEntry = (std::time::Instant, bool, Option<AmbientWidgetData>, bool);

static AMBIENT_INFO_CACHE: Mutex<Option<AmbientInfoCacheEntry>> = Mutex::new(None);

/// Stale-while-revalidate cache for the git status widget. Module-level so the
/// app can force a refresh the moment it mutates the repo (commit, shell, file
/// edits) instead of waiting out the TTL with a stale branch/dirty count.
type GitInfoCacheEntry = (std::time::Instant, Option<GitInfo>, bool);
static GIT_INFO_CACHE: Mutex<Option<GitInfoCacheEntry>> = Mutex::new(None);

/// Stale-while-revalidate cache for per-session todos plus their goal-level
/// assessments (closed feedback loop etc.). Module-level so the app can force a
/// refresh the moment it persists a todo write locally, instead of showing
/// the previous list until the TTL lapses.
type TodosCacheEntry = (std::time::Instant, SessionTodoSnapshot, bool);
type TodosCache = std::collections::HashMap<String, TodosCacheEntry>;
static TODOS_CACHE: std::sync::LazyLock<Mutex<TodosCache>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// Backdate `Instant::now()` by up to `amount`, saturating instead of
/// panicking when the clock's epoch is too recent.
///
/// `Instant` counts from boot on Windows (QPC) and Linux (CLOCK_MONOTONIC), so
/// `Instant::now() - one_hour` panics with "overflow when subtracting duration
/// from instant" when the machine booted more recently than that. This hit
/// real users right after a reboot: the git cache invalidation below runs
/// after every bash/edit tool, crashing the whole TUI (issue #424).
pub(crate) fn backdated_now(amount: Duration) -> std::time::Instant {
    let now = std::time::Instant::now();
    let mut backdate = amount;
    loop {
        if let Some(instant) = now.checked_sub(backdate) {
            return instant;
        }
        if backdate < Duration::from_millis(1) {
            return now;
        }
        backdate /= 2;
    }
}

/// Force the git-status widget cache to refetch on its next read.
///
/// Call this right after the app changes the working tree or HEAD (commits,
/// shell commands, file edits) so the info widget reflects the new repo state
/// immediately rather than after the TTL. Stale-while-revalidate still
/// applies: the next read returns the last value and kicks a background refresh.
pub(crate) fn invalidate_git_info_cache() {
    if let Ok(mut guard) = GIT_INFO_CACHE.lock()
        && let Some((ts, _cached, refreshing)) = guard.as_mut()
    {
        // Backdate the timestamp past the TTL so the next `gather_git_info`
        // treats the entry as expired and spawns a refresh, while still
        // returning the last-known value (no flicker to empty).
        *ts = backdated_now(Duration::from_secs(3600));
        *refreshing = false;
    }
}

#[derive(Clone, Default)]
pub(super) struct SessionTodoSnapshot {
    pub(super) todos: Vec<TodoItem>,
    pub(super) goals: Vec<crate::todo::TodoGoal>,
    pub(super) user_intention: Option<String>,
    pub(super) title: Option<String>,
}

impl SessionTodoSnapshot {
    fn load(session_id: &str) -> anyhow::Result<Self> {
        let todos = crate::todo::load_todos(session_id)?;
        let goals = crate::todo::load_goals(session_id)?;
        let plan = crate::todo::load_plan(session_id)?;
        let title = crate::todo::derive_session_title(&todos, &plan);
        Ok(Self {
            todos,
            goals,
            title,
            user_intention: plan.user_intention,
        })
    }
}

/// Refresh immediately when the client observes a completed todo write.
pub(crate) fn refresh_todos_cache_now(session_id: &str) {
    let started = std::time::Instant::now();
    let Ok(snapshot) = SessionTodoSnapshot::load(session_id) else {
        return;
    };
    if let Ok(mut cache) = TODOS_CACHE.lock() {
        if cache
            .get(session_id)
            .is_some_and(|(updated, _, _)| *updated >= started)
        {
            return;
        }
        cache.insert(
            session_id.to_string(),
            (std::time::Instant::now(), snapshot, false),
        );
    }
}

/// Publish local changes immediately, preserving the session metadata.
pub(crate) fn set_todos_cache_from_local_event(session_id: &str, todos: Vec<TodoItem>) {
    if let Ok(mut cache) = TODOS_CACHE.lock() {
        let entry = cache.entry(session_id.to_owned()).or_insert_with(|| {
            (
                std::time::Instant::now(),
                SessionTodoSnapshot::default(),
                false,
            )
        });
        let (updated, snapshot, refreshing) = entry;
        snapshot.title =
            crate::todo::session_title_from_intention(&todos, snapshot.user_intention.as_deref());
        snapshot.todos = todos;
        *updated = std::time::Instant::now();
        *refreshing = false;
    }
}

/// Force the ambient widget cache to refetch on its next read.
///
/// Call this after the app changes ambient state (e.g. the `schedule` tool
/// queues or cancels a task) so the ambient panel reflects the new queue/next
/// wake immediately rather than after the 2s TTL.
pub(crate) fn invalidate_ambient_info_cache() {
    if let Ok(mut guard) = AMBIENT_INFO_CACHE.lock()
        && let Some((ts, _enabled, _cached, refreshing)) = guard.as_mut()
    {
        *ts = backdated_now(Duration::from_secs(3600));
        *refreshing = false;
    }
}

/// Open a file/URL with the system opener, unless suppressed.
///
/// Every TUI-initiated `open::that_detached` must go through here: it honors
/// NO_BROWSER/ALPHACODE_NO_BROWSER and refuses to open anything from test binaries
/// (`browser_suppressed` detects the test harness), so `cargo test` runs never
/// pop browser windows, image viewers, or OAuth pages on the developer's
/// desktop.
pub(crate) fn open_path_or_url_detached(
    target: impl AsRef<std::ffi::OsStr>,
) -> std::io::Result<()> {
    if crate::alphacode_base::auth::browser_suppressed(false) {
        return Err(std::io::Error::other(
            "opening files/URLs is suppressed (NO_BROWSER/ALPHACODE_NO_BROWSER or test harness)",
        ));
    }
    open::that_detached(target)
}

#[derive(Clone)]
pub(super) struct CachedContextSnapshot {
    pub session_key: String,
    pub is_remote: bool,
    pub display_messages_version: u64,
    pub context_revision: u64,
    pub message_count: usize,
    pub compaction_count: usize,
    pub compaction_summary_chars: usize,
    pub is_compacting: bool,
    pub snapshot: crate::alphacode_tui::tui::ContextSnapshot,
}

pub(super) fn extract_bracketed_system_message(message: &str) -> Option<String> {
    let trimmed = message.trim();
    let body = trimmed.strip_prefix("[SYSTEM:")?.trim_start();
    let body = body.strip_suffix(']').unwrap_or(body).trim();
    if body.is_empty() {
        None
    } else {
        Some(body.to_string())
    }
}

pub(super) fn launch_client_executable() -> PathBuf {
    crate::build::client_update_candidate(crate::alphacode_selfdev_types::client_selfdev_requested())
        .map(|(path, _label)| path)
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| PathBuf::from("alphacode"))
}

pub(super) fn partition_queued_messages(
    messages: Vec<String>,
    reminders: Vec<String>,
) -> (Vec<String>, Option<String>, Vec<String>) {
    let mut user_messages = Vec::new();
    let mut display_system_messages = Vec::new();
    let mut reminder_parts = reminders;

    for message in messages {
        if let Some(system_message) = extract_bracketed_system_message(&message) {
            reminder_parts.push(system_message.clone());
            display_system_messages.push(system_message);
        } else {
            user_messages.push(message);
        }
    }

    let reminder = if reminder_parts.is_empty() {
        None
    } else {
        Some(reminder_parts.join("\n\n"))
    };

    (user_messages, reminder, display_system_messages)
}

/// Recover the legacy (non-CSI-u) encoding of the Ctrl+[ prompt-navigation
/// chord on macOS.
///
/// Legacy terminals have no way to say "Ctrl was held" for `ESC`: the byte for
/// Ctrl+[ *is* `ESC`, so crossterm reports a plain `Esc` and the chord is
/// indistinguishable from pressing Escape. Terminals that speak the kitty
/// keyboard protocol report `Char('[')` + CONTROL instead, so this fallback is
/// only needed for the legacy encoding.
///
/// `Char('5') + CONTROL` is deliberately left untouched. crossterm decodes the
/// legacy Ctrl+] byte (`0x1d`) as `Char('5')` + CONTROL, but a CSI-u-capable
/// terminal reports a genuine Ctrl+5 the very same way, so rewriting it to
/// `Char(']')` would silently steal the documented Ctrl+5..9 "jump to the Nth
/// most recent prompt" chord on every macOS terminal. Legacy macOS terminals
/// keep prompt navigation through the built-in Ctrl+J / Ctrl+K fallbacks, which
/// decode correctly everywhere.
#[cfg(target_os = "macos")]
pub(super) fn ctrl_bracket_fallback_to_esc(code: &mut KeyCode, modifiers: &mut KeyModifiers) {
    if !modifiers.contains(KeyModifiers::CONTROL) {
        return;
    }
    if *code == KeyCode::Esc {
        *code = KeyCode::Char('[');
    }
}

/// No legacy key encodings to recover outside macOS: every other platform's
/// terminals report the Ctrl+[ / Ctrl+] chords unambiguously.
#[cfg(not(target_os = "macos"))]
pub(super) fn ctrl_bracket_fallback_to_esc(_code: &mut KeyCode, _modifiers: &mut KeyModifiers) {}

/// Debug command file path.
///
/// Defaults to the per-user runtime dir rather than the shared temp dir:
/// `std::env::temp_dir()` is world-writable and (on Windows) shared between
/// all sessions of a user, so any local process could inject debug commands
/// into the TUI. `ALPHACODE_DEBUG_CMD_PATH` still wins for tester harnesses.
pub(super) fn debug_cmd_path() -> PathBuf {
    if let Ok(path) = std::env::var("ALPHACODE_DEBUG_CMD_PATH") {
        return PathBuf::from(path);
    }
    crate::storage::runtime_dir().join("alphacode_debug_cmd")
}

/// Debug response file path (see [`debug_cmd_path`] for the isolation notes).
pub(super) fn debug_response_path() -> PathBuf {
    if let Ok(path) = std::env::var("ALPHACODE_DEBUG_RESPONSE_PATH") {
        return PathBuf::from(path);
    }
    crate::storage::runtime_dir().join("alphacode_debug_response")
}

/// Whether `error` says the input/context window overflowed.
pub(super) fn is_context_limit_error(error: &str) -> bool {
    if crate::provider::openai_request::is_openai_encrypted_content_too_large_error(error) {
        return true;
    }
    crate::alphacode_provider_core::error_classification::is_context_limit_error(error)
}

/// Whether `error` is a provider HTTP 413 "request too large" / payload-size
/// rejection. This is distinct from a token-context overflow: it is driven by
/// the serialized request body size (dominated by inline base64 images), so it
/// is recovered by stripping oversized images rather than by token compaction.
pub(super) fn is_request_payload_too_large_error(error: &str) -> bool {
    crate::compaction::is_request_payload_too_large_error(error)
}

pub(super) fn format_cache_footer(
    read_tokens: Option<u64>,
    write_tokens: Option<u64>,
) -> Option<String> {
    let _ = (read_tokens, write_tokens);
    None
}

/// Format token count for display (e.g., 63000 -> "63K")
pub(super) fn format_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.0}k", tokens as f64 / 1_000.0)
    } else {
        format!("{}", tokens)
    }
}

/// Test-only clipboard sink.
///
/// A headless CI runner has no Wayland socket, no X11 display, and a
/// non-terminal stdout, so every real clipboard path correctly fails and
/// `copy_to_clipboard` returns false. Tests that only care about shortcut
/// wiring (does Alt+S reach the copy handler with the right text?) then fail
/// for an environment reason rather than a code reason. Capturing into this
/// sink lets those tests assert the wiring *and* the copied text without
/// depending on a desktop session (refs #596).
#[cfg(test)]
static TEST_CLIPBOARD: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub(super) fn effort_display_label(effort: &str) -> &str {
    match effort {
        "swarm" => "Swarm (light fan-out) [Beta]",
        "swarm-deep" => "Swarm Deep (Max + task graph) [Beta]",
        "max" => "Max",
        "xhigh" => "xHigh",
        "high" => "High",
        "medium" => "Medium",
        "low" => "Low",
        "none" => "None",
        other => other,
    }
}

pub(super) fn inferred_reasoning_efforts(
    provider_name: Option<&str>,
    model_name: Option<&str>,
) -> Vec<&'static str> {
    crate::alphacode_provider_core::inferred_reasoning_efforts(provider_name, model_name)
}

pub(super) fn effort_bar(index: usize, total: usize) -> String {
    let mut bar = String::new();
    for i in 0..total {
        if i == index {
            bar.push('●');
        } else {
            bar.push('○');
        }
    }
    bar
}

pub(super) fn service_tier_display_label(service_tier: &str) -> &str {
    match service_tier {
        "priority" | "fast" => "Fast",
        "flex" => "Flex",
        // Explicit disable values persisted by "/fast default off" (issue
        // #506) and accepted by the OpenAI runtime.
        "off" | "default" | "auto" | "none" => "Standard",
        other => other,
    }
}

pub(super) fn fast_mode_success_message(
    enabled: bool,
    label: &str,
    applies_next_request: bool,
) -> String {
    let status = if enabled { "on" } else { "off" };
    if applies_next_request {
        format!(
            "✓ Fast mode {} ({})\nApplies to the next request/turn. The current in-flight request keeps its existing tier.",
            status, label
        )
    } else {
        format!("✓ Fast mode {} ({})", status, label)
    }
}

pub(super) fn fast_mode_status_notice(enabled: bool, applies_next_request: bool) -> String {
    let status = if enabled { "on" } else { "off" };
    if applies_next_request {
        format!("Fast: {} (next request)", status)
    } else {
        format!("Fast: {}", status)
    }
}

pub(super) fn fast_mode_overview_message(
    enabled: bool,
    current_label: &str,
    default_enabled: bool,
    default_label: &str,
) -> String {
    format!(
        "Fast mode is {}.\nCurrent tier: {}\nSaved default: {} ({})\nUse /fast on, /fast off, or /fast default on|off.",
        if enabled { "on" } else { "off" },
        current_label,
        if default_enabled { "on" } else { "off" },
        default_label
    )
}

pub(super) fn fast_mode_default_message(default_enabled: bool, default_label: &str) -> String {
    format!(
        "Saved default fast mode is {}.\nDefault tier: {}\nUse /fast default on or /fast default off.",
        if default_enabled { "on" } else { "off" },
        default_label
    )
}

pub(super) fn mask_email(email: &str) -> String {
    let trimmed = email.trim();
    let Some((local, domain)) = trimmed.split_once('@') else {
        return trimmed.to_string();
    };

    if local.is_empty() {
        return format!("***@{}", domain);
    }

    let mut chars = local.chars();
    let first = chars.next().unwrap_or('*');
    let last = chars.last().unwrap_or(first);

    let masked_local = if local.chars().count() <= 2 {
        format!("{}*", first)
    } else {
        format!("{}***{}", first, last)
    };

    format!("{}@{}", masked_local, domain)
}

pub(super) fn gather_git_info() -> Option<GitInfo> {
    use std::time::Instant;

    // 30s, not 5s: each refresh is a `git status` subprocess whose
    // worktree scan is near-continuous on huge repos (worst on
    // Windows/AV). App-driven changes still refresh immediately via
    // `invalidate_git_info_cache`; only changes made outside the app
    // can now take up to the TTL to appear in the widget.
    const TTL: Duration = Duration::from_secs(30);

    if let Ok(mut guard) = GIT_INFO_CACHE.lock() {
        if let Some((ts, cached, refreshing)) = guard.as_mut() {
            if ts.elapsed() < TTL {
                return cached.clone();
            }
            if *refreshing {
                return cached.clone();
            }
            let stale = cached.clone();
            *refreshing = true;
            std::thread::spawn(|| {
                let result = gather_git_info_inner();
                if let Ok(mut guard) = GIT_INFO_CACHE.lock() {
                    *guard = Some((Instant::now(), result, false));
                }
            });
            return stale;
        }

        *guard = Some((backdated_now(TTL + Duration::from_secs(1)), None, true));
        std::thread::spawn(|| {
            let result = gather_git_info_inner();
            if let Ok(mut guard) = GIT_INFO_CACHE.lock() {
                *guard = Some((Instant::now(), result, false));
            }
        });
    }
    None
}

/// Load the current session's todo and title data through the same cache.
pub(super) fn gather_session_todo_snapshot(session_id: Option<&str>) -> SessionTodoSnapshot {
    use std::time::Instant;

    const TTL: Duration = Duration::from_secs(1);

    let Some(session_id) = session_id else {
        return SessionTodoSnapshot::default();
    };

    if let Ok(mut cache) = TODOS_CACHE.lock() {
        if let Some((ts, snapshot, refreshing)) = cache.get_mut(session_id) {
            if ts.elapsed() < TTL || *refreshing {
                return snapshot.clone();
            }
            let stale = snapshot.clone();
            *refreshing = true;
            let refresh_generation = *ts;
            let session_id = session_id.to_string();
            std::thread::spawn(move || {
                let refreshed = SessionTodoSnapshot::load(&session_id);
                if let Ok(mut cache) = TODOS_CACHE.lock()
                    && let Some((ts, snapshot, refreshing)) = cache.get_mut(&session_id)
                    && *ts == refresh_generation
                    && *refreshing
                {
                    if let Ok(refreshed) = refreshed {
                        *snapshot = refreshed;
                    }
                    *ts = Instant::now();
                    *refreshing = false;
                }
            });
            return stale;
        }

        // Seed the first frame so a restored idle session shows its snapshot
        // even if there is no subsequent render after a background read.
        drop(cache);
        let snapshot = SessionTodoSnapshot::load(session_id).unwrap_or_default();
        // A local event delivered during disk I/O takes precedence.
        if let Ok(mut cache) = TODOS_CACHE.lock() {
            if let Some((_, newer, _)) = cache.get(session_id) {
                return newer.clone();
            }
            cache.insert(
                session_id.to_string(),
                (Instant::now(), snapshot.clone(), false),
            );
        }
        return snapshot;
    }
    SessionTodoSnapshot::default()
}

/// The user's active goal for a session, resolved for the Session card.
///
/// Prefers the goal explicitly attached to this session; otherwise falls back
/// to the most relevant active goal for the working directory. Stale-while-
/// revalidate cached so the per-frame widget build never blocks on disk I/O.
/// This replaces the raw session identity the Session card used to show, which
/// carried no meaning for the user.
pub(super) fn gather_session_goal(
    session_id: Option<&str>,
    working_dir: Option<&Path>,
) -> Option<String> {
    use std::time::Instant;

    const TTL: Duration = Duration::from_secs(2);

    fn fetch(session_id: &str, working_dir: Option<&Path>) -> Option<String> {
        let attached = crate::goal::load_attached_goal(session_id, working_dir)
            .ok()
            .flatten();
        attached
            .or_else(|| {
                crate::goal::list_relevant_goals(working_dir)
                    .ok()
                    .and_then(|goals| {
                        goals
                            .into_iter()
                            .find(|goal| goal.status.as_str() == "active")
                    })
            })
            .map(|goal| goal.title)
            .filter(|title| !title.trim().is_empty())
    }

    struct GoalCacheEntry {
        updated: Instant,
        title: Option<String>,
        /// Stamp of the goal store the title was fetched from; `None`
        /// before the first fetch or when no stamp could be established
        /// (then every refresh re-fetches, as before).
        stamp: Option<u64>,
        refreshing: bool,
    }
    type GoalCache = std::collections::HashMap<String, GoalCacheEntry>;
    static CACHE: std::sync::LazyLock<Mutex<GoalCache>> =
        std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

    let session_id = session_id?;
    let key = format!(
        "{session_id}\0{}",
        working_dir.unwrap_or_else(|| Path::new("")).display()
    );
    let (stale, generation) = {
        let mut cache = CACHE.lock().ok()?;
        if let Some(entry) = cache.get(&key)
            && (entry.updated.elapsed() < TTL || entry.refreshing)
        {
            return entry.title.clone();
        }
        let stale = cache.get(&key).and_then(|entry| entry.title.clone());
        let stamp = cache.get(&key).and_then(|entry| entry.stamp);
        // A long-lived client may visit many sessions. Retain only a bounded
        // set of widget entries; an evicted worker cannot replace a newer one.
        if !cache.contains_key(&key)
            && cache.len() >= 128
            && let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, entry)| entry.updated)
                .map(|(key, _)| key.clone())
        {
            cache.remove(&oldest);
        }
        let generation = Instant::now();
        cache.insert(
            key.clone(),
            GoalCacheEntry {
                updated: generation,
                title: stale.clone(),
                stamp,
                refreshing: true,
            },
        );
        (stale, generation)
    };
    let worker_key = key.clone();
    let session_id = session_id.to_string();
    let working_dir = working_dir.map(Path::to_path_buf);
    // Even a cold lookup runs away from the event loop. Never hold the cache
    // lock while reading the goal store (which may live on a slow volume).
    if std::thread::Builder::new()
        .name("alphacode-goal-widget".into())
        .spawn(move || {
            // Stamp-gate: the TTL refresh only re-parses goal JSON when the
            // goal store actually changed (attachment or any goal file).
            // The stamp is taken before the fetch, so a change racing the
            // fetch leaves the stored stamp stale and the next refresh
            // re-fetches instead of blessing old data with a new stamp.
            let stamp = crate::goal::goal_widget_stamp(&session_id, working_dir.as_deref());
            let unchanged = stamp.is_some()
                && CACHE.lock().is_ok_and(|cache| {
                    cache.get(&worker_key).is_some_and(|entry| {
                        entry.updated == generation && entry.refreshing && entry.stamp == stamp
                    })
                });
            let title = if unchanged {
                None
            } else {
                Some(fetch(&session_id, working_dir.as_deref()))
            };
            if let Ok(mut cache) = CACHE.lock()
                && let Some(entry) = cache.get_mut(&worker_key)
                && entry.updated == generation
                && entry.refreshing
            {
                if let Some(title) = title {
                    entry.title = title;
                    entry.stamp = stamp;
                }
                entry.updated = Instant::now();
                entry.refreshing = false;
            }
        })
        .is_err()
        && let Ok(mut cache) = CACHE.lock()
        && let Some(entry) = cache.get_mut(&key)
        && entry.updated == generation
    {
        entry.refreshing = false;
    }
    stale
}

fn same_snapshot(
    a: &Option<std::sync::Arc<crate::memory_graph::MemoryGraph>>,
    b: &Option<std::sync::Arc<crate::memory_graph::MemoryGraph>>,
) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

pub(super) fn gather_memory_info(
    memory_enabled: bool,
    working_dir: Option<String>,
) -> Option<MemoryInfo> {
    use std::sync::Mutex;
    use std::time::Instant;

    /// Identity of the inputs a cached `MemoryInfo` was built from: the two
    /// shared graph snapshots plus the sidecar label. The snapshot cache is
    /// stamp-validated against the files on disk, so the same allocation
    /// means unchanged graph contents. The `Arc`s are held (not just their
    /// addresses) so a freed graph's address can never be reused by a
    /// different graph and false-match the stamp.
    type MemoryStamp = (
        Option<std::sync::Arc<crate::memory_graph::MemoryGraph>>,
        Option<std::sync::Arc<crate::memory_graph::MemoryGraph>>,
        Option<String>,
    );

    struct MemoryCache {
        directory: Option<String>,
        updated: Instant,
        value: Option<MemoryInfo>,
        stamp: Option<MemoryStamp>,
        refreshing: bool,
    }
    static CACHE: Mutex<Option<MemoryCache>> = Mutex::new(None);
    const TTL: Duration = Duration::from_secs(2);

    // When memory is disabled we still surface the stored counts (with a
    // DISABLED badge) so the user can see they have memories but recall is off.
    // Live activity and the sidecar model are suppressed in that case.
    let activity = if memory_enabled {
        crate::memory::get_activity()
    } else {
        None
    };
    // Backend discovery belongs to the background snapshot. Only activity
    // and the enabled state need to change at frame rate.
    let sidecar_available = crate::memory::memory_sidecar_enabled();
    let present = |cached: Option<MemoryInfo>| {
        let mut info = cached.unwrap_or_default();
        info.activity = activity;
        info.disabled = !memory_enabled;
        info.sidecar_available = sidecar_available;
        if !memory_enabled || !sidecar_available {
            info.sidecar_model = None;
        }
        (info.disabled
            || info.total_count > 0
            || info.activity.is_some()
            || info.sidecar_model.is_some())
        .then_some(info)
    };
    let Ok(mut guard) = CACHE.lock() else {
        return present(None);
    };
    let cached = guard
        .as_ref()
        .filter(|entry| entry.directory == working_dir);
    let value = cached.and_then(|entry| entry.value.clone());
    if cached.is_some_and(|entry| entry.refreshing || entry.updated.elapsed() < TTL) {
        drop(guard);
        return present(value);
    }
    let previous_stamp = cached.and_then(|entry| entry.stamp.clone());

    let started = Instant::now();
    *guard = Some(MemoryCache {
        directory: working_dir.clone(),
        updated: started,
        value: value.clone(),
        stamp: previous_stamp,
        refreshing: true,
    });
    drop(guard);
    let refresh = std::thread::Builder::new().spawn(move || {
        // Stamp-gate: loading the shared snapshots is two file stats on a
        // cache hit. When neither graph allocation nor the sidecar label
        // moved, the cached counts/topology are still exact, so skip the
        // recount and topology rebuild entirely.
        let (result, stamp) = {
            let (project_graph, global_graph, sidecar_available, sidecar_model) =
                load_memory_snapshots(working_dir.clone());
            let stamp: MemoryStamp = (
                project_graph.clone(),
                global_graph.clone(),
                sidecar_model.clone(),
            );
            let unchanged = CACHE.lock().is_ok_and(|guard| {
                guard.as_ref().is_some_and(|entry| {
                    entry.directory == working_dir
                        && entry.updated == started
                        && entry.refreshing
                        && entry.stamp.as_ref().is_some_and(|previous| {
                            same_snapshot(&previous.0, &stamp.0)
                                && same_snapshot(&previous.1, &stamp.1)
                                && previous.2 == stamp.2
                        })
                })
            });
            if unchanged {
                (None, Some(stamp))
            } else {
                (
                    Some(build_memory_info(
                        project_graph.as_deref(),
                        global_graph.as_deref(),
                        sidecar_available,
                        sidecar_model,
                    )),
                    Some(stamp),
                )
            }
        };
        if let Ok(mut guard) = CACHE.lock()
            && let Some(entry) = guard.as_mut()
            && entry.directory == working_dir
            && entry.updated == started
        {
            if let Some(result) = result {
                entry.value = result;
                entry.stamp = stamp;
            }
            entry.updated = Instant::now();
            entry.refreshing = false;
        }
    });
    if refresh.is_err()
        && let Ok(mut guard) = CACHE.lock()
        && let Some(entry) = guard.as_mut()
        && entry.updated == started
    {
        entry.refreshing = false;
    }
    present(value)
}

type MemorySnapshots = (
    Option<std::sync::Arc<crate::memory_graph::MemoryGraph>>,
    Option<std::sync::Arc<crate::memory_graph::MemoryGraph>>,
    bool,
    Option<String>,
);

/// Load the shared (non-cloning) graph snapshots plus sidecar label for the
/// memory widget. Graph load failures degrade to `None` snapshots (zero
/// counts), matching the previous `load_*_graph().ok()` behaviour.
fn load_memory_snapshots(working_dir: Option<String>) -> MemorySnapshots {
    let sidecar_available = crate::memory::memory_sidecar_enabled();
    let sidecar_model = if sidecar_available {
        let sidecar = crate::sidecar::Sidecar::new();
        Some(format!(
            "{} · {}",
            sidecar.backend_name(),
            sidecar.model_name()
        ))
    } else {
        None
    };

    use crate::alphacode_tui::memory::MemoryManager;

    // Scope the manager to the session working dir so the project count reads
    // the same projects/<hash>.json store the memory tool writes (issue #491).
    let manager = match working_dir.as_deref() {
        Some(dir) if !dir.trim().is_empty() => MemoryManager::new().with_project_dir(dir),
        _ => MemoryManager::new(),
    };
    // Stats/topology only: shared snapshots avoid deep-cloning both graphs
    // (and renormalizing search text) on every TTL refresh.
    let project_graph = manager.project_graph_snapshot().ok();
    let global_graph = manager.global_graph_snapshot().ok();

    (
        project_graph,
        global_graph,
        sidecar_available,
        sidecar_model,
    )
}

fn build_memory_info(
    project_graph: Option<&crate::memory_graph::MemoryGraph>,
    global_graph: Option<&crate::memory_graph::MemoryGraph>,
    sidecar_available: bool,
    sidecar_model: Option<String>,
) -> Option<MemoryInfo> {
    use crate::memory::MemoryCategory;

    fn category_name(category: &MemoryCategory) -> &str {
        match category {
            MemoryCategory::Fact => "fact",
            MemoryCategory::Preference => "preference",
            MemoryCategory::Entity => "entity",
            MemoryCategory::Correction => "correction",
            MemoryCategory::Custom(name) => name.as_str(),
        }
    }

    let (project_count, global_count, by_category) = {
        let mut by_category: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        let mut count_graph = |graph: Option<&crate::memory_graph::MemoryGraph>| {
            graph
                .map(|graph| {
                    for entry in graph.memories.values() {
                        // Borrowed key lookup first: only the first entry of
                        // each category allocates its name.
                        let name = category_name(&entry.category);
                        if let Some(count) = by_category.get_mut(name) {
                            *count += 1;
                        } else {
                            by_category.insert(name.to_string(), 1);
                        }
                    }
                    graph.memory_count()
                })
                .unwrap_or(0)
        };
        let project_count = count_graph(project_graph);
        let global_count = count_graph(global_graph);
        (project_count, global_count, by_category)
    };

    let total_count = project_count + global_count;
    let (graph_nodes, graph_edges) =
        crate::alphacode_tui::tui::info_widget::build_graph_topology(project_graph, global_graph);

    if total_count > 0 || sidecar_model.is_some() {
        Some(MemoryInfo {
            total_count,
            project_count,
            global_count,
            by_category,
            sidecar_available,
            sidecar_model,
            activity: None,
            disabled: false,
            graph_nodes,
            graph_edges,
        })
    } else {
        None
    }
}

pub(super) fn gather_ambient_info(ambient_enabled: bool) -> Option<AmbientWidgetData> {
    use std::time::Instant;
    const TTL: Duration = Duration::from_secs(2);

    if let Ok(mut guard) = AMBIENT_INFO_CACHE.lock() {
        if let Some((ts, cached_enabled, cached, refreshing)) = guard.as_mut() {
            if *cached_enabled == ambient_enabled && ts.elapsed() < TTL {
                return cached.clone();
            }
            if *cached_enabled == ambient_enabled && *refreshing {
                return cached.clone();
            }
            let stale = if *cached_enabled == ambient_enabled {
                cached.clone()
            } else {
                None
            };
            *refreshing = true;
            *cached_enabled = ambient_enabled;
            std::thread::spawn(move || {
                let result = gather_ambient_info_inner(ambient_enabled);
                if let Ok(mut guard) = AMBIENT_INFO_CACHE.lock() {
                    *guard = Some((Instant::now(), ambient_enabled, result, false));
                }
            });
            return stale;
        }

        *guard = Some((
            backdated_now(TTL + Duration::from_secs(1)),
            ambient_enabled,
            None,
            true,
        ));
        std::thread::spawn(move || {
            let result = gather_ambient_info_inner(ambient_enabled);
            if let Ok(mut guard) = AMBIENT_INFO_CACHE.lock() {
                *guard = Some((Instant::now(), ambient_enabled, result, false));
            }
        });
    }

    None
}

fn gather_ambient_info_inner(ambient_enabled: bool) -> Option<AmbientWidgetData> {
    let state = crate::ambient::AmbientState::load().unwrap_or_default();
    let manager = crate::ambient::AmbientManager::new().ok();
    let queue_items: Vec<_> = manager
        .as_ref()
        .map(|m| m.queue().items().to_vec())
        .unwrap_or_default();
    let queue_count = queue_items.len();
    let next_queue_item = queue_items.iter().min_by_key(|item| item.scheduled_for);
    let reminder_items: Vec<_> = queue_items
        .iter()
        .filter(|item| item.target.is_direct_delivery())
        .collect();
    let reminder_count = reminder_items.len();
    let next_reminder_item = reminder_items
        .iter()
        .min_by_key(|item| item.scheduled_for)
        .copied();

    if !ambient_enabled && reminder_count == 0 {
        return None;
    }

    let last_run_ago = state.last_run.map(|t| {
        let ago = chrono::Utc::now() - t;
        if ago.num_hours() > 0 {
            format!("{}h ago", ago.num_hours())
        } else {
            format!("{}m ago", ago.num_minutes().max(0))
        }
    });
    let next_wake = match &state.status {
        crate::ambient::AmbientStatus::Scheduled { next_wake } => {
            Some(format_countdown_until(*next_wake))
        }
        _ => None,
    };

    let next_queue_preview = next_queue_item.map(|item| {
        item.task_description
            .as_deref()
            .unwrap_or(&item.context)
            .to_string()
    });
    let next_reminder_preview = next_reminder_item.map(|item| {
        item.task_description
            .as_deref()
            .unwrap_or(&item.context)
            .to_string()
    });

    Some(AmbientWidgetData {
        show_widget: ambient_enabled || reminder_count > 1,
        status: state.status,
        queue_count,
        next_queue_preview,
        reminder_count,
        next_reminder_preview,
        last_run_ago,
        last_summary: state.last_summary,
        next_wake,
        next_reminder_wake: next_reminder_item
            .map(|item| format_countdown_until(item.scheduled_for)),
        budget_percent: None,
    })
}

#[cfg(test)]
pub(crate) fn clear_ambient_info_cache_for_tests() {
    if let Ok(mut guard) = AMBIENT_INFO_CACHE.lock() {
        *guard = None;
    }
}

#[cfg(test)]
#[path = "helpers/tests.rs"]
mod tests;

pub(crate) fn format_countdown_until(target: chrono::DateTime<chrono::Utc>) -> String {
    let secs = (target - chrono::Utc::now()).num_seconds().max(0);
    match secs {
        0..=59 => format!("in {}s", secs),
        60..=3599 => {
            let mins = secs / 60;
            let rem = secs % 60;
            if rem == 0 {
                format!("in {}m", mins)
            } else {
                format!("in {}m {}s", mins, rem)
            }
        }
        _ => {
            let hours = secs / 3600;
            let mins = (secs % 3600) / 60;
            if mins == 0 {
                format!("in {}h", hours)
            } else {
                format!("in {}h {}m", hours, mins)
            }
        }
    }
}

fn gather_git_info_inner() -> Option<GitInfo> {
    // Bounded: a hung git here pinned the cache's `refreshing` flag
    // forever, so the widget served stale data for the rest of the
    // session and the refresh thread/child leaked.
    let mut command = crate::alphacode_base::platform::helper_command("git");
    command
        .args([
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "--branch",
            "--ahead-behind",
        ])
        .env("LC_ALL", "C");
    let output = crate::alphacode_base::platform::command_output_capped(
        &mut command,
        std::time::Duration::from_secs(5),
        256 * 1024,
    )
    .ok()?;
    if !output.status.is_some_and(|status| status.success()) {
        return None;
    }
    parse_git_info(&String::from_utf8_lossy(&output.stdout))
}

fn parse_git_info(status: &str) -> Option<GitInfo> {
    let mut lines = status.lines();
    let header = lines.next()?.strip_prefix("## ")?;
    let (branch, tracking) = header.split_once("...").unwrap_or((header, ""));
    let branch = branch.strip_prefix("No commits yet on ").unwrap_or(branch);
    let branch = if branch == "HEAD (no branch)" {
        "HEAD"
    } else {
        branch
    }
    .to_string();
    let mut ahead = 0;
    let mut behind = 0;
    if let Some((_, summary)) = tracking.split_once(" [")
        && let Some(summary) = summary.strip_suffix(']')
    {
        for field in summary.split(", ") {
            if let Some(count) = field.strip_prefix("ahead ") {
                ahead = count.parse().unwrap_or(0);
            } else if let Some(count) = field.strip_prefix("behind ") {
                behind = count.parse().unwrap_or(0);
            }
        }
    }

    let mut modified = 0;
    let mut staged = 0;
    let mut untracked = 0;
    let mut dirty_files = Vec::new();

    for line in lines {
        let Some(file_path) = line.get(3..) else {
            continue;
        };
        let [index_status, worktree_status, ..] = line.as_bytes() else {
            continue;
        };
        if *index_status == b'?' {
            untracked += 1;
        } else {
            staged += usize::from(*index_status != b' ');
            modified += usize::from(*worktree_status != b' ' && *worktree_status != b'?');
        }

        if dirty_files.len() < 10 {
            dirty_files.push(file_path.to_string());
        }
    }

    Some(GitInfo {
        branch,
        modified,
        staged,
        untracked,
        ahead,
        behind,
        dirty_files,
    })
}

#[path = "helpers/clipboard_io.rs"]
mod clipboard_io;
pub(super) use clipboard_io::ClipboardWriteResult;
#[cfg(test)]
pub(crate) use clipboard_io::capture_clipboard_for_tests;
#[cfg(test)]
pub(crate) use clipboard_io::captured_clipboard_for_tests;
pub(super) use clipboard_io::clipboard_image;
pub(super) use clipboard_io::copy_to_clipboard;
pub(super) use clipboard_io::copy_to_clipboard_status;
pub(super) use clipboard_io::download_image_url;
pub(super) use clipboard_io::extract_image_url;
#[cfg(test)]
pub(crate) use clipboard_io::stop_capturing_clipboard_for_tests;

#[path = "helpers/terminal_launch.rs"]
mod terminal_launch;
pub(super) use terminal_launch::resume_target_manual_command;
pub(super) use terminal_launch::spawn_fresh_session_in_new_terminal;
#[cfg(unix)]
pub(super) use terminal_launch::spawn_in_new_terminal;
#[cfg(not(unix))]
pub(super) use terminal_launch::spawn_in_new_terminal;
pub(super) use terminal_launch::spawn_resume_target_in_new_terminal;
