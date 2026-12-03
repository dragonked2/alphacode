use super::{StdinInputRequest, Tool, ToolContext, ToolOutput};

#[derive(Debug)]
pub(super) struct CommandFailure {
    exit_code: Option<i64>,
    output: ToolOutput,
}

impl CommandFailure {
    pub(super) fn check(output: ToolOutput) -> Result<ToolOutput> {
        // A non-zero exit is a real failure only when it is NOT informational.
        // `grep` with no match exits 1, `test`/`[` exit 1 for a false condition,
        // and `find`/`ls` can exit 1 for an unreadable path -- all ordinary,
        // expected outcomes whose output is the *answer*, not an error. Treating
        // every one of them as a hard error painted a red `✖` over a correct
        // result and replaced the content with an error banner.
        if command_output_is_informational(&output) {
            return Ok(output);
        }
        match output
            .metadata
            .as_ref()
            .and_then(|value| value.get("process_exit_code"))
        {
            Some(status) if status.as_i64() != Some(0) => Err(Self {
                exit_code: status.as_i64(),
                output,
            }
            .into()),
            _ => Ok(output),
        }
    }

    pub(super) fn summary(&self) -> String {
        match self.exit_code {
            Some(code) => format!("Command exited with status {code}"),
            None => "Command terminated without an exit code".to_string(),
        }
    }
}

impl std::fmt::Display for CommandFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}\n\n{}", self.summary(), self.output.output)
    }
}

impl std::error::Error for CommandFailure {}

#[cfg(test)]
#[test]
fn classify_shell_exit_preserves_failure_output_and_distinguishes_handoff() {
    let completed = ToolOutput::new("expected output").with_metadata(serde_json::json!({
        "process_exit_code": 0,
    }));
    assert!(CommandFailure::check(completed).is_ok());
    let handoff = ToolOutput::new("still running").with_metadata(serde_json::json!({
        "background": true,
    }));
    assert!(CommandFailure::check(handoff).is_ok());
    for status in [serde_json::json!(7), serde_json::Value::Null] {
        let failed = ToolOutput::new("command diagnostic").with_metadata(serde_json::json!({
            "process_exit_code": status,
        }));
        let error = CommandFailure::check(failed).unwrap_err();
        assert!(error.is::<CommandFailure>());
        assert!(error.to_string().contains("command diagnostic"));
    }
}
use crate::alphacode_app_core::background::TaskResult;
use crate::alphacode_app_core::bus::{
    BackgroundTaskProgress, BackgroundTaskProgressKind, BackgroundTaskProgressSource,
};
#[allow(unused_imports)]
use crate::alphacode_app_core::smart_stream;
use crate::alphacode_app_core::stdin_detect::{self, StdinState};
use crate::alphacode_app_core::util::truncate_str;
use anyhow::Result;
use async_trait::async_trait;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
#[cfg(unix)]
use std::fs::OpenOptions;
use std::path::Path;
#[cfg(unix)]
use std::process::Command as StdCommand;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command as TokioCommand;

const MAX_OUTPUT_LEN: usize = 30000;
/// How much of a child stream to hold in memory while the command runs.
///
/// `format_command_output` truncates the *head* of the output at
/// [`MAX_OUTPUT_LEN`], so nothing past that point could ever reach the model
/// or the TUI. Reading the whole pipe anyway — which is what `read_to_string`
/// does — means a chatty command (`cargo build` on a cold target dir, `rg`
/// across `target/`, a verbose test run) buffers every byte it ever writes, in
/// stdout and stderr simultaneously, before that cap is applied. That is
/// unbounded memory for output that is always discarded, and it is the kind of
/// thing that takes down a session on a large build rather than merely slowing
/// it down.
///
/// The cap is set well above [`MAX_OUTPUT_LEN`] rather than equal to it so that
/// `smart_stream::filter_output`, which runs before truncation, still sees
/// enough input to make the same filtering decisions it used to.
const MAX_CAPTURED_STREAM_BYTES: usize = 4 * MAX_OUTPUT_LEN;

/// Read a child stream into a bounded prefix, then keep draining to EOF.
///
/// Draining after the cap is essential, not an optimisation: if the read
/// stopped at the cap the child would block forever writing into a full pipe
/// buffer, and the command would never exit. The discarded tail is thrown away
/// either way, because [`format_command_output`] truncates the head.
///
/// Returns lossy UTF-8 rather than erroring: the cap can land in the middle of
/// a multi-byte sequence, and substituting the replacement character is better
/// than dropping the entire captured prefix. Read failures are swallowed and
/// whatever was captured before them is returned, which is exactly what
/// `let _ = out.read_to_string(&mut buf)` used to leave behind.
///
/// Only the unix reload-persistable path and the tests read a file/stream
/// without needing the activity signal; the piped foreground path uses
/// [`read_stream_capped_tracked`] so it can auto-background a silent command.
#[cfg(any(unix, test))]
async fn read_stream_capped<R>(reader: &mut R, cap: usize) -> String
where
    R: AsyncRead + Unpin,
{
    let mut kept: Vec<u8> = Vec::with_capacity(cap.min(64 * 1024));
    let mut chunk = [0_u8; 16 * 1024];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(read) => {
                let room = cap.saturating_sub(kept.len());
                if room > 0 {
                    let take = room.min(read);
                    kept.extend_from_slice(&chunk[..take]);
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&kept).into_owned()
}
// Twenty-five minutes. The previous ceiling was five minutes, which killed
// ordinary work on this repository: a cold `cargo build`/`cargo test` of the
// root crate takes 10-12 minutes, so the command was terminated mid-run and the
// partial output made it look like a failure. Worse, the explicit `timeout`
// argument was clamped to the same ceiling, so asking for longer had no effect.
// A plain command now gets the budget a real build needs; anything genuinely
// longer still belongs in the background manager (`run_in_background`).
const DEFAULT_TIMEOUT_MS: u64 = 1_500_000;
// Upper bound on a single foreground command, kept separate from the default so
// the two can diverge later. It is deliberately generous: a value below the
// default would make `timeout` unable to extend anything, which is exactly the
// bug this replaced.
const MAX_TIMEOUT_MS: u64 = 1_500_000;
// 100 ms feels instant to the user on a local terminal but still keeps
// the `stdin_detect` syscall (inotify on Linux, lsof elsewhere) cheap.
// Previously this was 500 ms, which made interactive commands such as
// `sudo` or `python -i` feel sluggish.
const STDIN_POLL_INTERVAL_MS: u64 = 100;
const STDIN_INITIAL_DELAY_MS: u64 = 200;
const PROGRESS_MARKER_PREFIX: &str = "ALPHACODE_PROGRESS ";
const CHECKPOINT_MARKER_PREFIX: &str = "ALPHACODE_CHECKPOINT ";
const BACKGROUND_PROGRESS_GUIDANCE: &str = "For long-running background commands, prefer scripts or commands that periodically print progress updates. Best format: print lines starting with `ALPHACODE_PROGRESS ` followed by JSON like {\"percent\":42,\"message\":\"Running\"} or {\"current\":120,\"total\":1000,\"unit\":\"batches\",\"message\":\"Epoch 2/5\",\"eta_seconds\":30}. Supported JSON fields are `percent`, `message`, `current`, `total`, `unit`, `eta_seconds`, and optional `kind`=`indeterminate` or `kind`=`checkpoint`. For milestone-style wakeups, print `ALPHACODE_CHECKPOINT {\"message\":\"Unit tests passed\"}`. Generic fallback output that can be parsed includes `42%`, `3/10 tests`, `3 of 10 steps`, `1.5/3.0 GiB`, or phase lines like `Compiling ...`, `Downloading ...`, `Running ...`, and `Building ...`. If you are writing the script yourself, add these progress/checkpoint lines explicitly. Put large temporary files, worktrees, and virtual environments under `$ALPHACODE_SCRATCH_DIR`, not `/tmp`, because `/tmp` may be RAM-backed.";
#[cfg(not(windows))]
const BASH_TOOL_DESCRIPTION: &str = "Run a shell command (bash). Use POSIX syntax and forward slashes for paths. Primary tool for builds, tests, git, and system inspection. Pick the smallest command that answers the question, then inspect the output. Never claim a command succeeded unless you saw it succeed. Run `git commit` as its own command (no && chains or pipes) so the co-author attribution trailer can be appended. A command that goes silent for a sustained stretch is moved to the background automatically (not killed): you receive a task id, the output it produces stays readable with the `bg` tool while it runs, and the session wakes on completion. Pass \"auto_background\": false to keep a command in the foreground.";
#[cfg(windows)]
const WINDOWS_SHELL_TOOL_DESCRIPTION: &str = "Run a shell command in Git Bash (POSIX). Use POSIX syntax (ls, mv, rm, cp, grep, cat, find, xargs) and forward slashes for paths. Never use cmd.exe syntax (dir, copy, del, type) or PowerShell environment syntax ($env, Get-ChildItem); for PowerShell-only APIs use a wrapper script. Primary tool for builds, tests, git, and system inspection. Pick the smallest command that answers the question, then inspect the output. Never claim a command succeeded unless you saw it succeed. Run `git commit` as its own command (no && chains or pipes) so the co-author attribution trailer can be appended. A command that goes silent for a sustained stretch is moved to the background automatically (not killed): you receive a task id, the output it produces stays readable with the `bg` tool while it runs, and the session wakes on completion. Pass \"auto_background\": false to keep a command in the foreground.";
#[cfg(windows)]
const WINDOWS_CMD_SHELL_TOOL_DESCRIPTION: &str = "Run a shell command. Git Bash is not installed, so commands execute in cmd.exe. Use Windows syntax (dir, copy, del, type); POSIX utilities and pipelines may not be available. Quote URLs containing query parameters, especially `&` or `|`, with double quotes; unquoted URL operators are rejected before execution. Use `webfetch` for HTTP reads. For PowerShell-specific APIs, prefix with: powershell -NoProfile -Command '...'. This is your primary tool for local Windows commands. Always include error handling and use appropriate timeouts. Prefer targeted commands over full output. Run `git commit` as its own command (no && chains or pipes) so the co-author attribution trailer can be appended. A command that goes silent for a sustained stretch is moved to the background automatically (not killed): you receive a task id, the output it produces stays readable with the `bg` tool while it runs, and the session wakes on completion. Pass \"auto_background\": false to keep a command in the foreground.";

/// Keep the leading `head` bytes and trailing `tail` bytes of `text`, with a
/// marker naming exactly how much was removed in between.
///
/// Both cuts land on newline boundaries when one is available near the target,
/// so the model sees whole lines rather than a half-written one. Every cut is
/// taken with `is_char_boundary`, so multi-byte characters are never split —
/// splitting one would put invalid UTF-8 in the string and mangle the output.
///
/// The retained budget (`head + tail`) is the caller's `MAX_OUTPUT_LEN`; only
/// the marker is extra, because the byte count it reports is the whole point of
/// truncating.
fn truncate_middle(text: &str, head: usize, tail: usize) -> String {
    /// Largest index `<= from` that is a char boundary, preferring a newline.
    fn boundary_at_or_before(s: &str, from: usize) -> usize {
        let mut cut = from.min(s.len());
        while cut > 0 && !s.is_char_boundary(cut) {
            cut -= 1;
        }
        match s[..cut].rfind('\n') {
            Some(nl) if nl > cut / 2 => nl,
            _ => cut,
        }
    }

    /// Smallest index `>= from` that is a char boundary, preferring a newline.
    fn boundary_at_or_after(s: &str, from: usize) -> usize {
        let mut start = from.min(s.len());
        while start < s.len() && !s.is_char_boundary(start) {
            start += 1;
        }
        match s[start..].find('\n') {
            Some(nl) => start + nl + 1,
            None => start,
        }
    }

    let total_chars = text.len();
    let head_end = boundary_at_or_before(text, head);
    let tail_start = boundary_at_or_after(text, total_chars - tail);
    // If the two regions overlap there is nothing worth eliding, so hand back
    // the input untouched rather than emitting a marker around no content.
    if tail_start <= head_end {
        return text.to_string();
    }

    let removed = tail_start - head_end;
    format!(
        "{}\n\n[Output truncated: kept first {} and last {} of {} chars \
         (~{}k tokens); {} chars ({} lines) omitted from the middle]\n\n{}",
        &text[..head_end],
        head_end,
        total_chars - tail_start,
        total_chars,
        removed / 4 / 1000,
        removed,
        text[head_end..tail_start].lines().count(),
        &text[tail_start..],
    )
}

// ── automatic backgrounding ─────────────────────────────────────────────────
//
// A foreground command that emits no output for a long time previously blocked
// the agent until a human noticed and pressed Alt+B. Alt+B is a *hand-off*
// control: the work only escaped the foreground because a person intervened.
// With no human watching an autonomous session, a silent long build could stall
// the turn for its entire timeout. These knobs give the tool the same hand-off
// on its own, so the agent keeps working and is woken when the command finishes.
//
// The signal is output *staleness*, deliberately not absolute runtime: a
// command that keeps printing (a real `cargo build`, a test runner, a scanner)
// is making progress and stays in the foreground, where its output is streamed
// into the turn and no background card is needed. Only a command that has gone
// quiet long enough that a human would have reached for Alt+B is detached.

/// Default staleness (no stdout/stderr activity) before a foreground command is
/// auto-detached. The process continues and its result remains available.
/// Ninety seconds, not thirty: on a non-TTY child (Windows especially),
/// `git clone` and a cold `cargo build` routinely go quiet for longer
/// than 30 s while working normally, and detaching them exiles their
/// output to the background flow the user did not ask for.
const DEFAULT_AUTO_BACKGROUND_IDLE_MS: u64 = 90_000;
/// Floor for the configurable idle window. Below this the heuristic fires often
/// enough to be disruptive, and a command that prints once a minute would flap.
const MIN_AUTO_BACKGROUND_IDLE_MS: u64 = 10_000;
/// How often the supervisor samples output activity.
const AUTO_BACKGROUND_POLL_MS: u64 = 500;

/// Resolve the idle window that triggers auto-backgrounding.
///
/// `ALPHACODE_BASH_AUTO_BACKGROUND_IDLE_MS` accepts any millisecond value;
/// `0` disables the behaviour entirely (the pre-existing manual Alt+B path is
/// untouched either way). A positive value below the floor is clamped so a typo
/// cannot make the tool detach every command.
fn auto_background_idle() -> Duration {
    let raw = std::env::var("ALPHACODE_BASH_AUTO_BACKGROUND_IDLE_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_AUTO_BACKGROUND_IDLE_MS);
    if raw == 0 {
        return Duration::ZERO;
    }
    Duration::from_millis(raw.max(MIN_AUTO_BACKGROUND_IDLE_MS))
}

/// Whether a command is server-lifetime tooling whose interruption would break
/// the session. These keep the pre-existing behaviour (no automatic hand-off).
/// `run_in_background` is already handled before this point.
fn command_is_server_lifetime(command: &str) -> bool {
    const NEEDLES: &[&str] = &[
        "alphacode auto-poke",
        "alphacode overnight",
        "alphacode gateway",
        "cargo watch",
        "npm run dev",
        "pnpm dev",
        "yarn dev",
        "vite dev",
        "tail -f",
        "journalctl -f",
        "docker logs -f",
    ];
    let lowered = command.to_ascii_lowercase();
    NEEDLES.iter().any(|needle| lowered.contains(needle))
}

/// Whether the per-invocation opt-out was supplied.
fn auto_background_disabled(params: &BashInput) -> bool {
    params.auto_background == Some(false)
}

fn automatic_background_wake(
    explicit_wake: Option<bool>,
    mode: crate::tool::ToolExecutionMode,
) -> bool {
    explicit_wake.unwrap_or(matches!(mode, crate::tool::ToolExecutionMode::AgentTurn))
}

fn idle_handoff_due(idle: Duration, limit: Duration, awaiting_input: bool) -> bool {
    !limit.is_zero() && !awaiting_input && idle >= limit
}

/// Tracks output activity so a supervisor (or an inline loop) can tell whether a
/// command has gone quiet. Any byte written to either stream is activity.
///
/// All clones share one origin instant, so a reader task and the supervisor
/// measuring the same tracker compare against the same clock rather than two
/// `Instant`s taken microseconds apart.
#[derive(Clone)]
struct ActivityTracker {
    origin: Instant,
    last_activity_ms: Arc<AtomicU64>,
}

impl ActivityTracker {
    fn new() -> Self {
        Self {
            origin: Instant::now(),
            last_activity_ms: Arc::new(AtomicU64::new(0)),
        }
    }

    fn record(&self) {
        self.last_activity_ms
            .store(self.origin.elapsed().as_millis() as u64, Ordering::Relaxed);
    }

    /// Elapsed time since the last observed output, or since creation if the
    /// command has been silent from the start.
    fn idle(&self) -> Duration {
        let now = self.origin.elapsed().as_millis() as u64;
        Duration::from_millis(now.saturating_sub(self.last_activity_ms.load(Ordering::Relaxed)))
    }
}

/// Read a child stream into a bounded prefix, keep draining to EOF, and stamp
/// `activity` on every chunk so a silent command can be told apart from a busy
/// one. Same contract as [`read_stream_capped`]; the only addition is the
/// activity signal.
async fn read_stream_capped_tracked<R>(
    reader: &mut R,
    cap: usize,
    activity: ActivityTracker,
    live_sink: Option<Arc<std::sync::Mutex<String>>>,
) -> String
where
    R: AsyncRead + Unpin,
{
    let mut kept: Vec<u8> = Vec::with_capacity(cap.min(64 * 1024));
    let mut chunk = [0_u8; 16 * 1024];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(read) => {
                activity.record();
                let room = cap.saturating_sub(kept.len());
                let mut kept_chunk: &[u8] = &[];
                if room > 0 {
                    let take = room.min(read);
                    kept.extend_from_slice(&chunk[..take]);
                    kept_chunk = &chunk[..take];
                }
                // Mirror what this stream kept into the shared live
                // buffer, so a command adopted by the background manager
                // can report the output produced so far while it runs
                // instead of only after it exits.
                if let Some(sink) = &live_sink
                    && !kept_chunk.is_empty()
                    && let Ok(mut sink) = sink.lock()
                {
                    let room = cap.saturating_sub(sink.len());
                    if room > 0 {
                        let text = String::from_utf8_lossy(kept_chunk);
                        let mut end = room.min(text.len());
                        while end > 0 && !text.is_char_boundary(end) {
                            end -= 1;
                        }
                        sink.push_str(&text[..end]);
                    }
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&kept).into_owned()
}

/// The message returned in place of a live foreground result once a command has
/// been handed to the background manager.
fn auto_background_output(
    task_id: &str,
    display_name: &str,
    output_file: &str,
    status_file: &str,
    elapsed: Duration,
    wake: bool,
) -> String {
    format!(
        "Command became inactive and was automatically moved to the background \
         (not killed) to keep this session responsive.\n\n\
         Task ID: {}\n\
         Name: {}\n\
         Foreground time used: {:.1}s\n\
         Output file: {}\n\
         Status file: {}\n\n\
         The command is still running; do not rerun it unless you intentionally want a second copy.\n\
         {} Use `bg` with action=\"status\" and \
         task_id=\"{}\" to check progress, action=\"output\" to read the output produced so far, or action=\"wait\" to block on completion.\n\
         Continue only independent work; wait for the result before any dependent action or final claim.\n\
         If it was silent because it is genuinely interactive, rerun it in the foreground with \
         \"auto_background\": false.",
        task_id,
        display_name,
        elapsed.as_secs_f64(),
        output_file,
        status_file,
        if wake {
            "It will wake this session when it completes."
        } else {
            "Completion wake is disabled; wait for or inspect this task explicitly."
        },
        task_id,
    )
}

/// Build a clear timeout message. The `timeout` param is in milliseconds, which
/// agents frequently mistake for seconds (e.g. passing 1000 thinking it means
/// 1000s when it is 1s). Spell out the seconds equivalent and, for suspiciously
/// short timeouts, hint that the unit is milliseconds so the next attempt uses a
/// sane value instead of repeating the same mistake.
fn timeout_message(timeout_ms: u64) -> String {
    let secs = timeout_ms as f64 / 1000.0;
    let mut msg = format!("Command timed out after {}ms ({:.1}s)", timeout_ms, secs);
    if timeout_ms <= 5000 {
        msg.push_str(
            ". Note: the `timeout` parameter is in MILLISECONDS, not seconds. \
             If you meant a longer limit, pass a larger value (e.g. 1500000 = 25min) or omit `timeout`.",
        );
    }
    msg
}

fn progress_ratio_regex() -> Result<&'static regex::Regex> {
    static REGEX: LazyLock<Result<regex::Regex, regex::Error>> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)\b(?P<current>\d{1,6})\s*/\s*(?P<total>\d{1,6})\b(?:\s*(?P<unit>tests?|steps?|files?|items?|cases?|tasks?|targets?|chunks?|batches?|examples?|crates?|modules?|packages?|workers?))?",
        )
    });
    REGEX
        .as_ref()
        .map_err(|err| anyhow::anyhow!("invalid progress ratio regex: {err}"))
}

fn progress_of_regex() -> Result<&'static regex::Regex> {
    static REGEX: LazyLock<Result<regex::Regex, regex::Error>> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)\b(?P<current>\d{1,6})\s+of\s+(?P<total>\d{1,6})\b(?:\s+(?P<unit>tests?|steps?|files?|items?|cases?|tasks?|targets?|chunks?|batches?|examples?|crates?|modules?|packages?|workers?))?",
        )
    });
    REGEX
        .as_ref()
        .map_err(|err| anyhow::anyhow!("invalid progress-of regex: {err}"))
}

fn progress_byte_ratio_regex() -> Result<&'static regex::Regex> {
    static REGEX: LazyLock<Result<regex::Regex, regex::Error>> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)\b(?P<current>\d+(?:\.\d+)?)\s*/\s*(?P<total>\d+(?:\.\d+)?)\s*(?P<unit>bytes?|[kmgt]i?b)\b",
        )
    });
    REGEX
        .as_ref()
        .map_err(|err| anyhow::anyhow!("invalid progress byte-ratio regex: {err}"))
}

fn progress_percent_regex() -> Result<&'static regex::Regex> {
    static REGEX: LazyLock<Result<regex::Regex, regex::Error>> =
        LazyLock::new(|| regex::Regex::new(r"(?i)\b(?P<percent>100|[1-9]?\d)\s*%"));
    REGEX
        .as_ref()
        .map_err(|err| anyhow::anyhow!("invalid progress percent regex: {err}"))
}

#[derive(Deserialize)]
struct ProgressMarker {
    #[serde(default)]
    percent: Option<f32>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    current: Option<u64>,
    #[serde(default)]
    total: Option<u64>,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    eta_seconds: Option<u64>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    checkpoint: Option<bool>,
}

fn task_id_from_output_path(path: &Path) -> Option<&str> {
    path.file_stem()?.to_str()
}

fn parse_progress_kind(kind: Option<&str>) -> BackgroundTaskProgressKind {
    match kind {
        Some("indeterminate") => BackgroundTaskProgressKind::Indeterminate,
        _ => BackgroundTaskProgressKind::Determinate,
    }
}

fn summarize_background_command(description: Option<&str>, command: &str) -> String {
    if let Some(description) = description
        .map(str::trim)
        .filter(|description| !description.is_empty())
    {
        return truncate_str(description, 28).to_string();
    }

    let trimmed = command.trim();
    if trimmed.is_empty() {
        return "bash".to_string();
    }

    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let start = tokens
        .iter()
        .position(|token| !token.contains('='))
        .unwrap_or(0);
    let tokens = &tokens[start..];
    if tokens.is_empty() {
        return truncate_str(trimmed, 28).to_string();
    }

    let label = match tokens {
        ["python" | "python3" | "bash" | "sh" | "node", script, ..] => std::path::Path::new(script)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(script)
            .to_string(),
        ["cargo", subcommand, ..] => format!("cargo {}", subcommand),
        ["npm" | "pnpm" | "yarn", command, script, ..] if *command == "run" => {
            format!("{} {} {}", tokens[0], command, script)
        }
        [first, second, ..] => format!("{} {}", first, second),
        [first] => first.to_string(),
        [] => "bash".to_string(),
    };

    truncate_str(&label, 28).to_string()
}

fn parse_progress_marker_with_checkpoint(line: &str) -> Option<(BackgroundTaskProgress, bool)> {
    let payload = line.trim().strip_prefix(PROGRESS_MARKER_PREFIX)?.trim();
    let marker: ProgressMarker = serde_json::from_str(payload).ok()?;
    let is_checkpoint =
        marker.checkpoint.unwrap_or(false) || matches!(marker.kind.as_deref(), Some("checkpoint"));
    let kind = if marker.percent.is_some()
        || matches!((marker.current, marker.total), (_, Some(total)) if total > 0)
    {
        BackgroundTaskProgressKind::Determinate
    } else {
        parse_progress_kind(marker.kind.as_deref())
    };

    Some((
        BackgroundTaskProgress {
            kind,
            percent: marker.percent,
            message: marker.message,
            current: marker.current,
            total: marker.total,
            unit: marker.unit,
            eta_seconds: marker.eta_seconds,
            updated_at: Utc::now().to_rfc3339(),
            source: BackgroundTaskProgressSource::Reported,
        }
        .normalize(),
        is_checkpoint,
    ))
}

fn parse_checkpoint_marker(line: &str) -> Option<BackgroundTaskProgress> {
    let payload = line.trim().strip_prefix(CHECKPOINT_MARKER_PREFIX)?.trim();
    let marker: ProgressMarker = serde_json::from_str(payload).unwrap_or_else(|_| ProgressMarker {
        percent: None,
        message: Some(payload.to_string()),
        current: None,
        total: None,
        unit: None,
        eta_seconds: None,
        kind: Some("checkpoint".to_string()),
        checkpoint: Some(true),
    });

    Some(
        BackgroundTaskProgress {
            kind: BackgroundTaskProgressKind::Indeterminate,
            percent: marker.percent,
            message: marker.message,
            current: marker.current,
            total: marker.total,
            unit: marker.unit,
            eta_seconds: marker.eta_seconds,
            updated_at: Utc::now().to_rfc3339(),
            source: BackgroundTaskProgressSource::Reported,
        }
        .normalize(),
    )
}

fn progress_message_from_line(line: &str, matched_fragment: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(matched_fragment.trim()) {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn progress_from_counts(
    trimmed: &str,
    matched: &str,
    current: u64,
    total: u64,
    unit: Option<String>,
) -> Option<BackgroundTaskProgress> {
    if total < 2 || current > total {
        return None;
    }

    Some(
        BackgroundTaskProgress {
            kind: BackgroundTaskProgressKind::Determinate,
            percent: None,
            message: progress_message_from_line(trimmed, matched),
            current: Some(current),
            total: Some(total),
            unit,
            eta_seconds: None,
            updated_at: Utc::now().to_rfc3339(),
            source: BackgroundTaskProgressSource::ParsedOutput,
        }
        .normalize(),
    )
}

pub(super) fn parse_heuristic_progress(line: &str) -> Result<Option<BackgroundTaskProgress>> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    if let Some(captures) = progress_byte_ratio_regex()?.captures(trimmed) {
        let current = captures
            .name("current")
            .and_then(|m| m.as_str().parse::<f64>().ok());
        let total = captures
            .name("total")
            .and_then(|m| m.as_str().parse::<f64>().ok());
        if let (Some(current), Some(total), Some(matched)) = (current, total, captures.get(0))
            && total > 0.0
            && current <= total
        {
            return Ok(Some(
                BackgroundTaskProgress {
                    kind: BackgroundTaskProgressKind::Determinate,
                    percent: Some(((current / total) * 100.0) as f32),
                    message: progress_message_from_line(trimmed, matched.as_str()),
                    current: None,
                    total: None,
                    unit: captures
                        .name("unit")
                        .map(|unit| unit.as_str().to_ascii_lowercase()),
                    eta_seconds: None,
                    updated_at: Utc::now().to_rfc3339(),
                    source: BackgroundTaskProgressSource::ParsedOutput,
                }
                .normalize(),
            ));
        }
    }

    if let Some(captures) = progress_ratio_regex()?.captures(trimmed) {
        let current = captures
            .name("current")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        let total = captures
            .name("total")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        if let (Some(current), Some(total), Some(matched)) = (current, total, captures.get(0)) {
            return Ok(progress_from_counts(
                trimmed,
                matched.as_str(),
                current,
                total,
                captures
                    .name("unit")
                    .map(|unit| unit.as_str().to_ascii_lowercase()),
            ));
        }
    }

    if let Some(captures) = progress_of_regex()?.captures(trimmed) {
        let current = captures
            .name("current")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        let total = captures
            .name("total")
            .and_then(|m| m.as_str().parse::<u64>().ok());
        if let (Some(current), Some(total), Some(matched)) = (current, total, captures.get(0)) {
            return Ok(progress_from_counts(
                trimmed,
                matched.as_str(),
                current,
                total,
                captures
                    .name("unit")
                    .map(|unit| unit.as_str().to_ascii_lowercase()),
            ));
        }
    }

    if let Some(captures) = progress_percent_regex()?.captures(trimmed)
        && let (Some(percent), Some(matched)) = (
            captures
                .name("percent")
                .and_then(|m| m.as_str().parse::<f32>().ok()),
            captures.get(0),
        )
    {
        return Ok(Some(
            BackgroundTaskProgress {
                kind: BackgroundTaskProgressKind::Determinate,
                percent: Some(percent),
                message: progress_message_from_line(trimmed, matched.as_str()),
                current: None,
                total: None,
                unit: None,
                eta_seconds: None,
                updated_at: Utc::now().to_rfc3339(),
                source: BackgroundTaskProgressSource::ParsedOutput,
            }
            .normalize(),
        ));
    }

    const PHASE_PREFIXES: &[&str] = &[
        "Compiling ",
        "Downloading ",
        "Running ",
        "Building ",
        "Linking ",
        "Resolving ",
        "Fetching ",
        "Installing ",
    ];
    if PHASE_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
    {
        return Ok(Some(
            BackgroundTaskProgress {
                kind: BackgroundTaskProgressKind::Indeterminate,
                percent: None,
                message: Some(trimmed.to_string()),
                current: None,
                total: None,
                unit: None,
                eta_seconds: None,
                updated_at: Utc::now().to_rfc3339(),
                source: BackgroundTaskProgressSource::ParsedOutput,
            }
            .normalize(),
        ));
    }

    Ok(None)
}

async fn handle_background_output_line(
    output_path: &Path,
    file: &mut tokio::fs::File,
    raw_line: &str,
    stderr: bool,
) {
    if let Some(progress) = parse_checkpoint_marker(raw_line) {
        if let Some(task_id) = task_id_from_output_path(output_path) {
            let _ = crate::background::global()
                .update_checkpoint(task_id, progress)
                .await;
        }
        return;
    }

    if let Some((progress, is_checkpoint)) = parse_progress_marker_with_checkpoint(raw_line) {
        if let Some(task_id) = task_id_from_output_path(output_path) {
            let manager = crate::background::global();
            let _ = if is_checkpoint {
                manager.update_checkpoint(task_id, progress).await
            } else {
                manager.update_progress(task_id, progress).await
            };
        }
        return;
    }

    match parse_heuristic_progress(raw_line) {
        Ok(Some(progress)) => {
            if let Some(task_id) = task_id_from_output_path(output_path) {
                let _ = crate::background::global()
                    .update_progress(task_id, progress)
                    .await;
            }
            return;
        }
        Ok(None) => {}
        Err(err) => {
            let warning =
                format!("[alphacode warning] failed to parse background progress: {err}\n");
            file.write_all(warning.as_bytes()).await.ok();
            file.flush().await.ok();
        }
    }

    let rendered = if stderr {
        format!("[stderr] {}\n", raw_line)
    } else {
        format!("{}\n", raw_line)
    };
    file.write_all(rendered.as_bytes()).await.ok();
    file.flush().await.ok();
}

fn tool_scratch_dir() -> Option<std::path::PathBuf> {
    let dir = std::env::var_os("ALPHACODE_SCRATCH_DIR")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            crate::storage::alphacode_dir()
                .ok()
                .map(|dir| dir.join("scratch"))
        })?;
    crate::storage::ensure_dir(&dir).ok()?;
    Some(dir)
}

/// Export the disk-backed scratch dir to tool shells on every platform.
///
/// On Windows (Git Bash path) POSIX scripts still read `$TMPDIR` / expect
/// `$ALPHACODE_SCRATCH_DIR`, and without this they silently wrote large
/// temp artifacts to `C:\Users\<u>\AppData\Local\Temp` instead. Windows-native
/// `TEMP`/`TMP` are intentionally left untouched so cmd.exe fallback and
/// installers keep their expected semantics.
fn configure_tool_scratch(command: &mut TokioCommand) {
    if let Some(dir) = tool_scratch_dir() {
        command
            .env("TMPDIR", &dir)
            .env("ALPHACODE_SCRATCH_DIR", dir);
    }
}

#[cfg(unix)]
struct ProcessGroupKillGuard {
    pid: Option<u32>,
}

#[cfg(unix)]
impl ProcessGroupKillGuard {
    fn new(pid: Option<u32>) -> Self {
        Self { pid }
    }

    fn disarm(&mut self) {
        self.pid = None;
    }
}

#[cfg(unix)]
impl Drop for ProcessGroupKillGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.pid {
            let _ = crate::platform::signal_detached_process_group(pid, libc::SIGKILL);
        }
    }
}

/// Cached path to Git Bash on Windows, resolved once at startup.
/// `None` when Git Bash is not installed; falls back to `cmd.exe`.
#[cfg(windows)]
static GIT_BASH_PATH: LazyLock<Option<String>> = LazyLock::new(|| {
    crate::alphacode_base::platform::git_bash_path().map(|path| path.to_string_lossy().into_owned())
});

#[cfg(windows)]
fn configure_shell_process(command: &mut TokioCommand) {
    crate::alphacode_base::platform::hide_helper_console(command.as_std_mut());
    // Captured Python output must not inherit the Windows ANSI code page.
    // Apply to both Git Bash and cmd.exe, including background commands.
    command
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1");
}

fn build_shell_command(cmd_str: &str) -> TokioCommand {
    #[cfg(windows)]
    {
        // Prefer Git Bash when available so POSIX commands (ls, grep, cat, etc.)
        // work as documented. Only fall back to cmd.exe when Git Bash is not
        // installed, in which case the model receives cmd.exe-compatible output
        // and should use Windows-native commands.
        if let Some(ref bash_path) = *GIT_BASH_PATH {
            let mut cmd = TokioCommand::new(bash_path);
            cmd.arg("-c").arg(with_pipefail(cmd_str));
            configure_tool_scratch(&mut cmd);
            configure_shell_process(&mut cmd);
            crate::alphacode_core::env::strip_internal_env(&mut cmd);
            cmd
        } else {
            let mut cmd = TokioCommand::new("cmd.exe");
            // cmd.exe does not use the standard C runtime argument-decoding rules.
            // Tokio's `raw_arg` is specifically provided for `cmd.exe /C`. Wrap
            // the full command in the outer quotes expected by cmd so its inner
            // quotes reach child programs intact. `/D` disables AutoRun hooks and
            // `/S` selects the documented quote handling used with this form.
            cmd.args(["/D", "/S", "/C"])
                .raw_arg(format!("\"{cmd_str}\""));
            configure_shell_process(&mut cmd);
            crate::alphacode_core::env::strip_internal_env(&mut cmd);
            cmd
        }
    }
    #[cfg(not(windows))]
    {
        let mut cmd = TokioCommand::new("bash");
        cmd.arg("-c").arg(with_pipefail(cmd_str));
        configure_tool_scratch(&mut cmd);
        crate::alphacode_core::env::strip_internal_env(&mut cmd);
        cmd
    }
}

/// Prefix a POSIX shell command with `set -o pipefail` so a failure anywhere in
/// a pipeline is visible in the exit status.
///
/// Without it only the *last* command decides the status, so
/// `curl -s "$url" | grep -i welcome | head` exits 0 whenever `head` succeeds —
/// even when `curl` could not connect, or `grep` matched nothing. The tool then
/// sees exit 0 with empty output and reports the literal string "ok", a false
/// success claim. A real session hit exactly this: a login check piped through
/// `grep … | head` reported "ok" while nothing had been verified, and the
/// conclusion built on it was wrong.
///
/// No `-e` is added and `allexport` is untouched: this changes what the exit
/// status *means*, never how the user's own command runs.
fn with_pipefail(cmd_str: &str) -> String {
    // `2>/dev/null` keeps shells that predate pipefail silent; if the option is
    // unavailable the command still runs exactly as before.
    format!("set -o pipefail 2>/dev/null; {cmd_str}")
}

/// Whether an empty "ok" may be masking a failed upstream pipeline stage.
///
/// This is the only signal available on the cmd.exe fallback, which has no
/// `pipefail`: its status already describes just the final command. Reporting
/// it keeps an empty success from a piped command from reading as verified.
fn pipeline_success_is_unverified(
    cmd_str: &str,
    output_is_empty: bool,
    exit_code: Option<i32>,
) -> bool {
    output_is_empty && exit_code == Some(0) && cmd_str.contains('|')
}

/// Whether a command's non-zero exit status is an expected, informative outcome
/// rather than a failure worth surfacing as an error.
///
/// The bash tool is used for discovery as much as for building: `grep` to find a
/// symbol, `rg` to confirm a pattern is absent, `test -f` to branch on a path's
/// existence. All of those signal "nothing matched"/"not there" through a
/// non-zero status while printing the answer on stdout. Escalating that to a
/// tool error hid the result behind a red ✖ banner and told the model the run
/// had failed, which is both wrong and a direct cause of retry spirals.
///
/// This only relaxes the exit status; the output (including the `Exit code: N`
/// line appended by [`format_command_output`]) is still returned unchanged, so a
/// reader can always see that the command exited non-zero. Genuine failures --
/// a compiler error, a missing program (127), an OOM kill (137), a signal --
/// are not in the informational set and still raise.
pub(super) fn command_output_is_informational(output: &ToolOutput) -> bool {
    let Some(code) = output
        .metadata
        .as_ref()
        .and_then(|value| value.get("process_exit_code"))
        .and_then(|value| value.as_i64())
    else {
        return false;
    };
    if code == 0 {
        return true;
    }
    // 1 is the universal "the predicate was false / nothing matched" status.
    // It is the search-and-compare idiom, not a crash. Every other non-zero
    // status keeps its failure meaning.
    if code != 1 {
        return false;
    }
    // A signal-closed pipeline stage (`find | head` under `pipefail` reports
    // 141) is similarly routine; but 141 is not 1, so it is handled by the
    // hint in `format_command_output` rather than being silently swallowed.
    let text = &output.output;
    !contains_failure_marker(text)
}

/// Substrings that mean "this exit 1 is a real error, not a no-match".
///
/// Kept deliberately small and specific: an empty or answer-only output with
/// status 1 is informational, but any of these phrases means the command
/// actually broke and must keep its error status.
///
/// The scan is ASCII case-insensitive and allocation-free. The previous shape
/// (`text.to_ascii_lowercase()` then `contains`) copied the entire output -- which
/// can be tens of kilobytes -- just to look for twelve short markers, and did it
/// twice per non-zero exit once the informational check landed. `haystack` is
/// scanned in place instead.
fn contains_failure_marker(text: &str) -> bool {
    const FAILURE_MARKERS: &[&str] = &[
        "error:",
        "fatal:",
        "command not found",
        "no such file or directory",
        "permission denied",
        "cannot open",
        "syntax error",
        "unexpected eof",
        "traceback (most recent call last)",
        "panic",
        "segmentation fault",
        "core dumped",
    ];
    let haystack = text.as_bytes();
    FAILURE_MARKERS
        .iter()
        .any(|marker| contains_ascii_case_insensitive(haystack, marker.as_bytes()))
}

/// Whether `haystack` contains `needle`, comparing ASCII letters
/// case-insensitively. Both inputs must be UTF-8 text; a byte-wise scan is safe
/// here because every marker and every marker character is ASCII, and ASCII
/// bytes never occur inside a multi-byte UTF-8 sequence.
fn contains_ascii_case_insensitive(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

#[cfg(unix)]
/// Open a detached command's output file owner-only (0600), the same
/// treatment the background manager gives its own output files. The file
/// holds arbitrary command output; until now this path created it with the
/// umask default (typically 0644) and was only mitigated by the task
/// directory being 0700. `mode()` applies at creation, so a pre-existing
/// file is tightened explicitly.
#[cfg(unix)]
fn open_detached_output(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    if let Err(error) = crate::alphacode_core::fs::set_permissions_owner_only(path) {
        crate::logging::warn(&format!(
            "Failed to restrict detached output file {} to owner-only: {error}",
            path.display()
        ));
    }
    Ok(file)
}

#[cfg(unix)]
fn build_detached_shell_wrapper(command: &str) -> StdCommand {
    let mut cmd = StdCommand::new("bash");
    cmd.arg("-lc")
        .arg(
            r#"eval "$ALPHACODE_RELOAD_DETACH_COMMAND"; status=$?; printf '\n--- Command finished with exit code: %s ---\n' "$status"; exit "$status""#,
        )
        .env("ALPHACODE_RELOAD_DETACH_COMMAND", command);
    if let Some(dir) = tool_scratch_dir() {
        cmd.env("TMPDIR", &dir).env("ALPHACODE_SCRATCH_DIR", dir);
    }
    // This wrapper runs a model-supplied command string, so it gets the same
    // environment treatment as the normal bash tool path.
    crate::alphacode_core::env::strip_internal_env(&mut cmd);
    cmd
}

fn format_command_output(mut output: String, exit_code: Option<i32>) -> String {
    // Reduce context bloat without size caps: the truncation below keeps both
    // ends of an oversized output, and the filter's head-only caps would
    // otherwise discard the tail before it could be preserved.
    let filter_result = smart_stream::filter_output_reduction_only("bash", &output);
    if filter_result.was_filtered {
        let was_significant = filter_result.significant_reduction();
        let summary = filter_result.summary.clone();
        output = filter_result.filtered;
        // Append filtering stats if significant reduction occurred
        if was_significant && let Some(ref s) = summary {
            output.push_str(&format!("\n\n[smart_stream] {}", s));
        }
    }

    if output.len() > MAX_OUTPUT_LEN {
        // Keep BOTH ends. The lines that decide whether a command succeeded
        // live at the end — `test result: ok. 24 passed; 0 failed`, a fuzzer's
        // total, a grep's `note: showing 12 of 137 matches` — while the start
        // holds the invocation and the first results. A head-only cut threw
        // away exactly the evidence a caller needs to judge the outcome, which
        // is why long runs looked like they had produced nothing conclusive.
        let head = MAX_OUTPUT_LEN * 3 / 5;
        let tail = MAX_OUTPUT_LEN - head;
        output = truncate_middle(&output, head, tail);
    }

    if let Some(code) = exit_code.filter(|code| *code != 0) {
        let lower = output.to_ascii_lowercase();
        // Exit 1 with an answer-only output is informational. Say so with a
        // marker the TUI does not paint as an error, so a correct `grep` miss or
        // a false `test` no longer shows a red ✖ over the user's own result.
        // The transcript-render heuristic keys on `Exit code:`; `Note:` does not
        // match it, and the hint below already explains what status 1 means.
        let informational = code == 1 && !contains_failure_marker(&output);
        if informational {
            output.push_str("\n\nNote: exit status 1 (informational, not an error)");
        } else {
            output.push_str(&format!("\n\nExit code: {}", code));
        }

        // On Windows, common failure patterns get actionable hints so the
        // model self-corrects instead of spiraling through retries.
        #[cfg(windows)]
        {
            if lower.contains("is not recognized as an internal or external command")
                || lower.contains("'.' is not recognized")
            {
                output.push_str(
                    "\nHint: Check whether the command is installed and on PATH. Use cmd.exe syntax in the Windows fallback shell and POSIX syntax in Git Bash. Use webfetch for a simple HTTP read.",
                );
            }
        }
        // Cross-platform actionable hints for common failures.
        // Group by exit code ranges for more specific guidance.
        if lower.contains("unexpected eof") || lower.contains("unterminated quoted string") {
            output.push_str("\nHint: Check that shell quotes and heredoc delimiters are paired. Put multiline code in a separate script to avoid nested shell quoting.");
        } else if lower.contains("command not found") || lower.contains("no such file or directory")
        {
            output.push_str(
                "\nHint: Command or path not found. Check spelling, ensure the \
                 program is installed and in PATH, or use an absolute path.",
            );
        } else if lower.contains("permission denied") {
            output.push_str(
                "\nHint: Permission denied. Check file ownership/mode or use a path you own.",
            );
        } else if lower.contains("no space left on device") {
            output.push_str("\nHint: Disk full. Remove temp files or free space before retrying.");
        } else if lower.contains("cannot allocate memory") || lower.contains("out of memory") {
            output
                .push_str("\nHint: Out of memory. Reduce scope or split into smaller operations.");
        } else if lower.contains("killed") || lower.contains("sigkill") || lower.contains("sigterm")
        {
            output.push_str("\nHint: Process killed (likely OOM or timeout). Reduce scope.");
        } else if lower.contains("interrupted") || lower.contains("sigint") {
            output.push_str("\nHint: Process interrupted. If unintended, retry the command.");
        } else if code == 126 {
            output.push_str(
                "\nHint: Permission denied on executable. Check file is executable (chmod +x).",
            );
        } else if code == 127 {
            output.push_str("\nHint: Command not found. Check the command name and PATH.");
        } else if code == 130 {
            output.push_str("\nHint: Process terminated by Ctrl+C (SIGINT).");
        } else if code == 137 {
            output
                .push_str("\nHint: Process killed (OOM or SIGKILL). Reduce scope or check memory.");
        } else if code == 141 {
            // 128 + SIGPIPE. `find | head`, `cat | head` and `grep | head` close
            // the upstream stage as soon as the reader has enough, so `pipefail`
            // reports the upstream stage's SIGPIPE. The pipeline still produced
            // the answer, so this is expected, not a failure.
            output.push_str(
                "\nHint: SIGPIPE (141): a reader in the pipeline (`head`, `grep -m`, \
                 `sed q`) closed early, so an earlier stage was signalled. This is \
                 normal for a truncated pipeline and does not mean the command failed.",
            );
        } else if informational {
            output.push_str(
                "\nHint: Exit status 1 without an error message is usually an \
                 informational result (`grep`/`rg` found no match, `test` was false, \
                 `diff` found differences). The output above is the answer.",
            );
        } else if (2..=125).contains(&code) {
            // Standard shell exit codes: generic failure hint
            output.push_str("\nHint: Command failed. Check the error output above for details.");
        }
    } else if exit_code.is_none() {
        // `ExitStatus::code()` is `None` when the process was killed by a signal
        // (SIGKILL from the OOM killer, SIGTERM from a timeout, SIGINT from a
        // Ctrl+C). That is a *failure*, not "success with no output": both
        // branches above use `Option::filter`, so `None` used to fall straight
        // through to the "ok" marker below. An OOM-killed `cargo build` was
        // therefore reported to the model as "ok", which is precisely the
        // false positive this tool's own description warns against ("never
        // claim a command succeeded unless you actually saw it succeed").
        output.push_str(
            "\n\n[terminated by signal; no exit code available — treat this command as FAILED]",
        );
    }

    if output.trim().is_empty() {
        // Short marker. The TUI still draws a frame around the tool
        // output, so the previous 8-word sentence made the box wider than
        // necessary. The exit-code line above already conveys success vs
        // failure, so "ok" is the smallest meaningful token here.
        match exit_code {
            // Signalled death: `code()` is `None`. Never report this as ok.
            None => "(empty output, terminated by signal — treat as FAILED)".to_string(),
            Some(0) => "ok".to_string(),
            Some(code) => format!("(empty output, exit code: {code})"),
        }
    } else {
        output
    }
}

#[cfg(test)]
mod utf8_truncation_tests {
    #[cfg(any(windows, unix))]
    use super::build_shell_command;
    use super::{
        ActivityTracker, DEFAULT_AUTO_BACKGROUND_IDLE_MS, DEFAULT_TIMEOUT_MS,
        MAX_CAPTURED_STREAM_BYTES, MAX_OUTPUT_LEN, MAX_TIMEOUT_MS, MIN_AUTO_BACKGROUND_IDLE_MS,
        auto_background_idle, command_is_server_lifetime, read_stream_capped_tracked,
        truncate_middle,
    };
    use super::{BashTool, Tool, ToolContext, format_command_output, read_stream_capped};
    use serde_json::json;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    /// Regression: a pipeline whose *first* stage failed reported success.
    ///
    /// `curl … | grep … | head` exits 0 whenever `head` succeeds, so a failed
    /// connection or an empty grep looked identical to success and the tool
    /// printed a bare "ok". A real session built a conclusion on exactly that.
    #[test]
    fn pipefail_wrapper_is_prepended_to_the_command() {
        let wrapped = super::with_pipefail("echo hi | grep hi");
        assert!(
            wrapped.starts_with("set -o pipefail"),
            "the wrapper must enable pipefail before the user command: {wrapped}"
        );
        assert!(
            wrapped.ends_with("echo hi | grep hi"),
            "the user command must be passed through unmodified: {wrapped}"
        );
    }

    /// On the cmd.exe fallback there is no `pipefail`, so an empty success from
    /// a pipeline must be labelled unverified rather than reported as "ok".
    #[test]
    fn empty_pipeline_success_is_marked_unverified() {
        assert!(super::pipeline_success_is_unverified(
            "curl -s u | grep x | head",
            true,
            Some(0)
        ));
        // A non-pipeline command's empty success is genuine.
        assert!(!super::pipeline_success_is_unverified(
            "true",
            true,
            Some(0)
        ));
        // A nonzero status is already reported as a failure.
        assert!(!super::pipeline_success_is_unverified(
            "a | b",
            true,
            Some(1)
        ));
        // Real output needs no caveat.
        assert!(!super::pipeline_success_is_unverified(
            "a | b",
            false,
            Some(0)
        ));
    }

    /// A background run must resume the agent that launched it. The regression
    /// was silent: the command finished, the status file said `completed`, and
    /// the session stayed idle until someone pressed Alt+B.
    #[test]
    fn background_runs_wake_the_agent_by_default() {
        assert!(
            super::wake_for_background_run(None, Some(true)),
            "run_in_background must imply wake so completion resumes the agent"
        );
        // An explicit wake still opts in on its own.
        assert!(super::wake_for_background_run(Some(true), None));
        assert!(super::wake_for_background_run(Some(true), Some(false)));
        // Foreground runs never wake, and neither does an explicit opt-out.
        assert!(!super::wake_for_background_run(None, None));
        assert!(!super::wake_for_background_run(Some(false), Some(true)));
        assert!(super::automatic_background_wake(
            None,
            super::super::ToolExecutionMode::AgentTurn
        ));
        assert!(!super::automatic_background_wake(
            Some(false),
            super::super::ToolExecutionMode::AgentTurn
        ));
        assert!(!super::automatic_background_wake(
            None,
            super::super::ToolExecutionMode::Direct
        ));
        let limit = Duration::from_secs(30);
        assert!(!super::idle_handoff_due(limit, limit, true));
        assert!(super::idle_handoff_due(limit, limit, false));
        assert!(!super::idle_handoff_due(limit, Duration::ZERO, false));
    }

    #[tokio::test]
    async fn timed_handoff_keeps_result_and_wakes_agent() {
        #[cfg(windows)]
        let command = "powershell -NoProfile -Command \"Start-Sleep -Milliseconds 800; Write-Output BACKGROUND_TEST_OK\"";
        #[cfg(not(windows))]
        let command = "sleep 1; printf BACKGROUND_TEST_OK";
        let output = BashTool::new()
            .execute(
                json!({"command": command, "timeout": 50}),
                ToolContext {
                    session_id: "bash-handoff-regression".into(),
                    message_id: "message".into(),
                    tool_call_id: "handoff".into(),
                    working_dir: None,
                    stdin_request_tx: None,
                    graceful_shutdown_signal: None,
                    execution_mode: super::super::ToolExecutionMode::AgentTurn,
                },
            )
            .await
            .expect("handoff succeeds");
        let task_id = output
            .metadata
            .as_ref()
            .and_then(|m| m.get("task_id"))
            .and_then(|id| id.as_str())
            .expect("background task id");
        let manager = crate::background::global();
        let status = manager.status(task_id).await.expect("registered task");
        assert!(
            status.wake,
            "automatic handoff must wake the originating agent"
        );
        // Completion includes shell startup and scheduling on a shared runner;
        // this regression checks retained output and wake behavior, not latency.
        #[cfg(windows)]
        let completion_budget = Duration::from_secs(120);
        #[cfg(not(windows))]
        let completion_budget = Duration::from_secs(15);
        let deadline = tokio::time::Instant::now() + completion_budget;
        loop {
            let status = manager
                .status(task_id)
                .await
                .expect("task remains available");
            if !matches!(
                status.status,
                crate::alphacode_app_core::bus::BackgroundTaskStatus::Running
            ) {
                assert!(matches!(
                    status.status,
                    crate::alphacode_app_core::bus::BackgroundTaskStatus::Completed
                ));
                let path = output.metadata.as_ref().unwrap()["output_file"]
                    .as_str()
                    .unwrap();
                assert!(
                    tokio::fs::read_to_string(path)
                        .await
                        .unwrap()
                        .contains("BACKGROUND_TEST_OK")
                );
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "background task {task_id} did not finish within {completion_budget:?}; last status: {:?}",
                status.status
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_shell_captures_python_output_as_utf8() {
        let output = build_shell_command("python -c \"print(chr(0x2192) + chr(0x2630))\"")
            .output()
            .await
            .expect("Python fixture");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8(output.stdout).unwrap().contains("→☰"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_store_bash_alias_is_not_treated_as_git_bash() {
        use std::path::Path;
        assert!(crate::alphacode_base::platform::is_wsl_bash_shim(
            Path::new(r"C:\Users\runner\AppData\Local\Microsoft\WindowsApps\bash.exe")
        ));
        assert!(crate::alphacode_base::platform::is_wsl_bash_shim(
            Path::new(r"C:\Windows\System32\bash.exe")
        ));
        assert!(!crate::alphacode_base::platform::is_wsl_bash_shim(
            Path::new(r"C:\Program Files\Git\bin\bash.exe")
        ));
    }

    #[tokio::test]
    async fn reported_diagnostic_echo_returns_real_tool_output() {
        let output = BashTool::new()
            .execute(
                json!({"command":"echo DIAGNOSTIC_TEST_OK", "timeout":10000}),
                ToolContext {
                    session_id: "bash-reported-diagnostic".into(),
                    message_id: "message".into(),
                    tool_call_id: "diagnostic".into(),
                    working_dir: None,
                    stdin_request_tx: None,
                    graceful_shutdown_signal: None,
                    execution_mode: super::super::ToolExecutionMode::Direct,
                },
            )
            .await
            .expect("diagnostic command completes");
        let rendered = format!("{output:?}");
        assert!(rendered.contains("DIAGNOSTIC_TEST_OK"), "{rendered}");
        assert!(!rendered.contains("session interrupted"));
    }

    #[tokio::test]
    async fn empty_command_is_rejected_before_spawn() {
        let error = BashTool::new()
            .execute(
                json!({"command": "   "}),
                ToolContext {
                    session_id: "bash-empty-command-test".to_string(),
                    message_id: "message".to_string(),
                    tool_call_id: "tool".to_string(),
                    working_dir: None,
                    stdin_request_tx: None,
                    graceful_shutdown_signal: None,
                    execution_mode: super::super::ToolExecutionMode::Direct,
                },
            )
            .await
            .expect_err("blank shell command should not spawn a process");
        assert!(error.to_string().contains("non-empty `command`"));
    }

    /// Recovering `command` from a loosely-shaped payload.
    ///
    /// These are the shapes a model actually emits, and each one used to fail
    /// with the same unhelpful "missing field `command`" even though a usable
    /// command was right there.
    #[test]
    fn command_is_recovered_from_loosely_shaped_payloads() {
        // The aliases the schema already advertises.
        assert_eq!(
            super::super::coerce_command_field(&json!({"cmd": "ls -la"}), "bash").unwrap(),
            "ls -la"
        );
        assert_eq!(
            super::super::coerce_command_field(&json!({"shell": "ls -la"}), "bash").unwrap(),
            "ls -la"
        );
        // A capitalised key. The old alias scan was case-sensitive.
        assert_eq!(
            super::super::coerce_command_field(&json!({"Command": "ls -la"}), "bash").unwrap(),
            "ls -la"
        );
        // A bare string payload.
        assert_eq!(
            super::super::coerce_command_field(&json!("ls -la"), "bash").unwrap(),
            "ls -la"
        );
        // The documented key still wins over an alias.
        assert_eq!(
            super::super::coerce_command_field(&json!({"command": "real", "cmd": "alias"}), "bash")
                .unwrap(),
            "real"
        );
    }

    /// The single-string fallback that `coerce_text_arg` allows would be
    /// actively dangerous here, because `BashInput` has other string fields.
    ///
    /// Executing `intent` or `justification` as a shell line is how a
    /// description of what to do turns into a command that does it.
    #[test]
    fn descriptive_fields_are_never_executed_as_the_command() {
        for payload in [
            json!({"intent": "clean up the tmp directory"}),
            json!({"justification": "the user asked for a cleanup"}),
            json!({"intent": "list files"}),
        ] {
            let error = super::super::coerce_command_field(&payload, "bash")
                .expect_err("a descriptive field must not become the command");
            assert!(
                error.to_string().contains("missing field `command`"),
                "unexpected error for {payload}: {error}"
            );
        }
    }

    /// An empty argument object is unrecoverable — but the error must still be
    /// actionable and command-shaped rather than pointing at a file path.
    #[test]
    fn a_truly_empty_call_gets_a_command_shaped_error() {
        let error = super::super::coerce_command_field(&json!({}), "bash").unwrap_err();
        let message = error.to_string();
        assert!(message.contains("missing field `command`"), "{message}");
        assert!(
            message.contains("ls -la"),
            "the fix-it line must show a command: {message}"
        );
        assert!(
            !message.contains("/path/to/file"),
            "a file-path example is wrong for bash: {message}"
        );
    }

    #[test]
    fn format_command_output_truncates_on_utf8_boundary() {
        let input = format!("{}é", "a".repeat(29_999));
        // `Some(0)` leaves the string free of trailing status text. With `None`
        // the signal-failure verdict is appended *after* the retained tail by
        // design, so the check for the last character uses a clean exit.
        let output = format_command_output(input.clone(), Some(0));
        // The marker must still signal that the original bytes are no longer
        // recoverable from this string. Truncation keeps both ends, so the
        // multi-byte 'é' at the very end is part of the retained tail: a cut
        // that split it would put invalid UTF-8 in the result.
        assert!(
            output.contains("[Output truncated:"),
            "expected truncation marker in: {output:?}"
        );
        assert!(output.starts_with('a'), "head lost: {output:?}");
        assert!(
            output.ends_with('é'),
            "tail (multi-byte char) must survive: {output:?}"
        );

        // A `None` exit code appends the signal verdict after the tail; the
        // multi-byte char must still be intact in front of it.
        let signalled = format_command_output(input, None);
        assert!(signalled.contains('é'), "tail mangled: {signalled:?}");
        assert!(
            signalled.ends_with("FAILED]"),
            "signal verdict missing: {signalled:?}"
        );
    }

    /// Truncation must keep the *end* of a long run. The verdict line lives
    /// there (`test result: ok. 24 passed; 0 failed`) and a head-only cut hid
    /// it, which is why a long command looked like it produced nothing
    /// conclusive.
    #[test]
    fn truncation_preserves_the_tail_verdict() {
        let verdict = "test result: ok. 24 passed; 0 failed; 0 ignored";
        let body = "x".repeat(MAX_OUTPUT_LEN * 2);
        let output = format_command_output(format!("{body}\n{verdict}\n"), None);
        assert!(
            output.contains(verdict),
            "tail verdict was cut from truncated output"
        );
        assert!(output.contains("[Output truncated:"));
        assert!(output.contains("omitted from the middle"));
    }

    /// The head must survive too, and the marker must name how much vanished so
    /// the caller can judge what it is missing.
    #[test]
    fn truncation_keeps_the_head_and_reports_the_gap() {
        let input: String = (0..4000).map(|i| format!("line {i}\n")).collect();
        let output = format_command_output(input, None);
        assert!(output.contains("[Output truncated:"), "{output}");
        assert!(output.starts_with("line 0"), "head lost: {output}");
        assert!(
            output.contains("chars (") && output.contains("lines) omitted"),
            "marker must name the removed byte and line count: {output}"
        );
    }

    /// Neither cut may split a multi-byte character. These cuts land mid-sequence
    /// by construction; a split would produce invalid UTF-8 and mangle output.
    #[test]
    fn truncate_middle_never_splits_a_multibyte_char() {
        let text = "\u{2192}".repeat(4000); // 3-byte chars: cuts land mid-char
        let out = truncate_middle(&text, 1000, 1000);
        assert!(std::str::from_utf8(out.as_bytes()).is_ok());
        assert!(out.starts_with('\u{2192}'), "head corrupted");
        assert!(out.ends_with('\u{2192}'), "tail corrupted");
        assert!(out.contains("omitted from the middle"));
    }

    /// Auto-backgrounding exists so an autonomous session is never blocked on a
    /// silent command waiting for a human to press Alt+B. The policy must be
    /// individually testable: server-lifetime tooling has to stay exempt, and the
    /// idle window must never be so small that it detaches ordinary work.
    #[test]
    fn auto_background_policy_is_conservative() {
        let default_idle = auto_background_idle();
        assert!(default_idle >= Duration::from_millis(MIN_AUTO_BACKGROUND_IDLE_MS));
        assert!(default_idle <= Duration::from_millis(DEFAULT_AUTO_BACKGROUND_IDLE_MS));

        for command in [
            "alphacode auto-poke --once",
            "tail -f /tmp/a.log",
            "docker logs -f api",
            "cargo watch -x test",
        ] {
            assert!(
                command_is_server_lifetime(command),
                "{command} should be exempt from auto-backgrounding"
            );
        }
        for command in [
            "cargo build --release",
            "npm test",
            "git status",
            "nuclei -l hosts",
        ] {
            assert!(
                !command_is_server_lifetime(command),
                "{command} should remain eligible for auto-backgrounding"
            );
        }
    }

    /// The tracker is shared between the reader tasks and the supervisor, so a
    /// clone must observe the same clock and a record must reset the idle
    /// measurement rather than only advancing it.
    #[test]
    fn activity_tracker_measures_silence_from_last_output() {
        let mut tracker = ActivityTracker::new();
        tracker.origin -= Duration::from_secs(1);
        let clone = tracker.clone();
        assert!(tracker.idle() >= Duration::from_secs(1));

        let earliest_record = tracker.origin.elapsed().as_millis() as u64;
        tracker.record();
        let latest_record = tracker.origin.elapsed().as_millis() as u64;
        let recorded = clone.last_activity_ms.load(Ordering::Relaxed);
        assert!((earliest_record..=latest_record).contains(&recorded));
    }

    /// Both streams must feed the tracker: a command that only writes to stderr
    /// is still making progress and must not be detached.
    #[tokio::test]
    async fn tracked_reader_marks_activity_on_every_stream() {
        let mut tracker = ActivityTracker::new();
        tracker.origin -= Duration::from_secs(1);
        let mut reader = std::io::Cursor::new(b"partial progress\n".to_vec());
        let captured = read_stream_capped_tracked(&mut reader, 1024, tracker.clone(), None).await;
        assert_eq!(captured, "partial progress\n");
        assert!(
            tracker.last_activity_ms.load(Ordering::Relaxed) >= 1_000,
            "reader output must refresh activity"
        );
    }

    /// A real build needs a long budget, and the cap must not sit *below* the
    /// default: that made an explicit `timeout` unable to extend anything, which
    /// is what killed 10-minute test runs at 600s.
    #[test]
    fn timeout_default_and_cap_allow_a_real_build() {
        const { assert!(DEFAULT_TIMEOUT_MS >= 1_200_000) }; // at least 20 minutes
        const { assert!(MAX_TIMEOUT_MS >= DEFAULT_TIMEOUT_MS) };
        // A request above the old 600_000 ceiling must now survive intact.
        let requested = 1_400_000u64;
        assert_eq!(requested.min(MAX_TIMEOUT_MS), requested);
    }

    /// The capture cap is the whole point of `read_stream_capped`: output past
    /// it can never reach the model, so it must not be retained.
    #[tokio::test]
    async fn read_stream_capped_keeps_only_the_prefix() {
        let payload = "x".repeat(64 * 1024);
        let mut reader = std::io::Cursor::new(payload.into_bytes());
        let captured = read_stream_capped(&mut reader, 1024).await;
        assert_eq!(captured.len(), 1024);
        assert_eq!(captured, "x".repeat(1024));
    }

    /// Draining past the cap is what stops a chatty child from blocking forever
    /// on a full pipe. If the reader stopped early, the remaining bytes would
    /// still be sitting in the buffer, so assert they were consumed.
    #[tokio::test]
    async fn read_stream_capped_drains_past_the_cap() {
        let payload = "y".repeat(200 * 1024);
        let mut reader = std::io::Cursor::new(payload.into_bytes());
        let captured = read_stream_capped(&mut reader, 4096).await;
        assert_eq!(captured.len(), 4096);
        assert_eq!(
            reader.position(),
            200 * 1024,
            "reader must reach EOF so the child is never blocked on a full pipe"
        );
    }

    /// A cap that lands mid-sequence must not drop the whole captured prefix
    /// (which is what an `InvalidData` error from `read_to_string` would do).
    #[tokio::test]
    async fn read_stream_capped_survives_a_split_multibyte_sequence() {
        // "é" is two bytes; a cap of 3 splits the second character.
        let payload = "aéé".as_bytes().to_vec();
        let mut reader = std::io::Cursor::new(payload);
        let captured = read_stream_capped(&mut reader, 3).await;
        assert!(captured.starts_with('a'));
        assert!(
            captured.chars().any(|c| c == 'é'),
            "expected the complete leading character to survive: {captured:?}"
        );
    }

    /// The foreground and detached paths must agree, and the cap must be above
    /// the post-filter truncation point so `smart_stream` still sees enough
    /// input to make the same decisions it used to.
    #[test]
    fn capture_cap_stays_above_the_output_truncation_point() {
        const { assert!(MAX_CAPTURED_STREAM_BYTES > MAX_OUTPUT_LEN) };
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn build_shell_command_uses_cmd_and_executes_command() {
        // build_shell_command prefers Git Bash over cmd.exe on Windows
        // so POSIX commands work as documented. This test exercises the
        // cmd.exe fallback path; if Git Bash is installed the fallback
        // is intentionally never taken, and the assertion below would
        // fire on a POSIX-running shell that has no `call` builtin.
        if super::GIT_BASH_PATH.is_some() {
            eprintln!(
                "skipping: Git Bash is installed, build_shell_command uses bash instead of cmd.exe",
            );
            return;
        }
        let output = build_shell_command("echo hello-from-cmd")
            .output()
            .await
            .expect("run cmd command");
        assert!(output.status.success(), "cmd command should succeed");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.to_ascii_lowercase().contains("hello-from-cmd"),
            "unexpected stdout: {}",
            stdout
        );

        let probe_path = std::env::temp_dir().join(format!(
            "alphacode-cmd-quoting-probe-{}.cmd",
            std::process::id()
        ));
        std::fs::write(
            &probe_path,
            concat!(
                "@echo off\r\n",
                "if \"%~1\"==\"text with spaces\" if \"%~2\"==\"\" (\r\n",
                "  echo quoted-argument-ok\r\n",
                "  exit /b 0\r\n",
                ")\r\n",
                "echo first=[%~1] second=[%~2]\r\n",
                "exit /b 1\r\n",
            ),
        )
        .expect("write cmd quoting probe");

        let quoted_command = format!("call \"{}\" \"text with spaces\"", probe_path.display());
        let quoted_output = build_shell_command(&quoted_command)
            .output()
            .await
            .expect("run cmd quoting probe");
        let _ = std::fs::remove_file(&probe_path);
        let quoted_stdout = String::from_utf8_lossy(&quoted_output.stdout);
        let quoted_stderr = String::from_utf8_lossy(&quoted_output.stderr);
        assert!(
            quoted_output.status.success(),
            "quoted argument should remain one child-process argument; stdout={quoted_stdout:?} stderr={quoted_stderr:?}"
        );
        assert!(
            quoted_stdout.contains("quoted-argument-ok"),
            "unexpected quoted-command stdout: {quoted_stdout}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn build_shell_command_uses_disk_backed_scratch_directory() {
        // The scratch dir is resolved from the alphacode home directory, which
        // concurrent tests repoint and tear down. Without this lock another
        // test can delete the scratch tree between creation and the assertion
        // below, which fails on a path that the shell itself just used.
        let _env_guard = crate::storage::lock_test_env();
        let expected = super::tool_scratch_dir().expect("alphacode scratch directory");
        let output =
            build_shell_command("printf '%s\\n%s\\n' \"$TMPDIR\" \"$ALPHACODE_SCRATCH_DIR\"")
                .output()
                .await
                .expect("run bash command");
        assert!(output.status.success(), "bash command should succeed");
        let stdout = String::from_utf8(output.stdout).expect("utf-8 scratch paths");
        let paths = stdout.lines().collect::<Vec<_>>();
        let expected = expected.to_string_lossy().into_owned();
        assert_eq!(paths, vec![expected.as_str(), expected.as_str()]);
        assert!(std::path::Path::new(&expected).is_dir());
    }
}

pub struct BashTool;

impl BashTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Deserialize)]
struct BashInput {
    #[serde(alias = "cmd", alias = "commands", alias = "script", alias = "shell")]
    command: String,
    #[serde(default)]
    intent: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u64_from_string_or_number"
    )]
    timeout: Option<u64>,
    #[serde(default)]
    run_in_background: Option<bool>,
    /// Foreground only: opt out of automatic backgrounding when the command is
    /// silent past the idle window. `None` (the default) allows the hand-off;
    /// `false` keeps the command in the foreground until it finishes or its
    /// timeout is reached.
    auto_background: Option<bool>,
    #[serde(default = "default_true", deserialize_with = "default_true_if_null")]
    notify: bool,
    #[serde(default)]
    wake: Option<bool>,
    /// Set only when re-issuing a call the gate refused (#604).
    #[serde(default)]
    justification: Option<String>,
}

fn default_true() -> bool {
    true
}

/// Providers may encode an omitted optional field as explicit JSON null.
/// Preserve the default without coercing strings or changing explicit false.
fn default_true_if_null<'de, D>(deserializer: D) -> std::result::Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or_else(default_true))
}

#[cfg(test)]
mod input_contract_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bash_notify_null_uses_the_same_default_as_omission() {
        for value in [
            json!({"command": "echo ok"}),
            json!({"command": "echo ok", "notify": null}),
        ] {
            let input: BashInput = serde_json::from_value(value).unwrap();
            assert!(input.notify);
        }
    }

    #[test]
    fn shell_descriptions_carry_the_standalone_commit_hint() {
        // `git_attribution::with_alphacode_co_author` only rewrites a lone
        // `git commit` line; compound commands are deliberately left alone so
        // the rewrite can never corrupt a quoted message. The tool
        // descriptions must steer the model to the form the rewrite covers.
        // Each shell description only exists on its target platform, so the
        // loop is assembled per-cfg rather than listing all three constants.
        let descriptions: &[&str] = &[
            #[cfg(not(windows))]
            BASH_TOOL_DESCRIPTION,
            #[cfg(windows)]
            WINDOWS_SHELL_TOOL_DESCRIPTION,
            #[cfg(windows)]
            WINDOWS_CMD_SHELL_TOOL_DESCRIPTION,
        ];
        for description in descriptions {
            assert!(
                description.contains("Run `git commit` as its own command"),
                "shell tool description lost the standalone-commit hint"
            );
        }
        // The hint and the rewrite stay in agreement: the hinted form is
        // attributed, the discouraged compound form is not.
        assert!(
            super::super::git_attribution::with_alphacode_co_author("git commit -m x").is_some()
        );
        assert!(
            super::super::git_attribution::with_alphacode_co_author("git commit -m x && git push")
                .is_none()
        );
    }

    #[test]
    fn bash_optional_nulls_match_the_advertised_tool_interface() {
        let input: BashInput = serde_json::from_value(json!({
            "command": "echo ok",
            "intent": null,
            "timeout": null,
            "run_in_background": null,
            "auto_background": null,
            "notify": null,
            "wake": null,
            "justification": null
        }))
        .unwrap();
        assert!(input.notify);
        assert_eq!(input.run_in_background, None);
        assert_eq!(input.auto_background, None);
        assert_eq!(input.wake, None);
        assert_eq!(input.timeout, None);
    }

    #[test]
    fn bash_notify_preserves_explicit_boolean_values() {
        for notify in [false, true] {
            let input: BashInput = serde_json::from_value(json!({
                "command": "echo ok", "notify": notify
            }))
            .unwrap();
            assert_eq!(input.notify, notify);
        }
    }

    #[test]
    fn bash_notify_rejects_invalid_types_instead_of_guessing() {
        for notify in [json!("false"), json!(0), json!([]), json!({})] {
            assert!(
                serde_json::from_value::<BashInput>(json!({
                    "command": "echo ok", "notify": notify
                }))
                .is_err()
            );
        }
    }
}

/// Whether a background run should wake the agent when it finishes.
///
/// `run_in_background: true` used to leave `wake` at its `false` default, so a
/// finished task wrote its status file and then nothing happened: the session
/// idled until a human pressed Alt+B. Alt+B is the *hand-off* control (move a
/// running tool to the background), not a resume mechanism, so a run that was
/// already launched in the background had no way to report back to the agent
/// that requested it. An explicit `wake` still wins, so callers that prefer to
/// poll with `bg wait` can opt out.
fn wake_for_background_run(explicit_wake: Option<bool>, run_in_background: Option<bool>) -> bool {
    explicit_wake.unwrap_or(run_in_background.unwrap_or(false))
}

/// Repair the common Windows invocation `python3 ...` when Python is
/// installed outside PATH. Only the leading interpreter token is rewritten;
/// the user's script and arguments remain untouched.
#[cfg(windows)]
async fn resolve_python_command(command: &str) -> String {
    let leading = command.len() - command.trim_start().len();
    let trimmed = &command[leading..];
    let token_end = trimmed
        .char_indices()
        .find_map(|(index, character)| character.is_whitespace().then_some(index))
        .unwrap_or(trimmed.len());
    let token = &trimmed[..token_end];
    if !matches!(token, "python" | "python3") {
        return command.to_string();
    }
    let Some(interpreter) = super::python::replacement_for_missing_command(token).await else {
        return command.to_string();
    };

    let interpreter = interpreter.to_string_lossy();
    let quoted = if GIT_BASH_PATH.is_some() {
        let path = interpreter.replace('\\', "/").replace('\'', "'\\''");
        format!("'{path}'")
    } else {
        format!("\"{}\"", interpreter.replace('"', ""))
    };
    format!("{}{}{}", &command[..leading], quoted, &trimmed[token_end..])
}

#[path = "bash_destructive_gate.rs"]
mod destructive_gate;
use destructive_gate::destructive_command_refusal;
#[async_trait]
impl Tool for BashTool {
    fn name(&self) -> &str {
        "bash"
    }

    fn description(&self) -> &str {
        #[cfg(windows)]
        {
            if GIT_BASH_PATH.is_some() {
                WINDOWS_SHELL_TOOL_DESCRIPTION
            } else {
                WINDOWS_CMD_SHELL_TOOL_DESCRIPTION
            }
        }
        #[cfg(not(windows))]
        {
            BASH_TOOL_DESCRIPTION
        }
    }

    fn parameters_schema(&self) -> Value {
        destructive_gate::bash_parameters_schema()
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        // Alias-tolerant recovery first: models routinely send `cmd`/`script`,
        // capitalise the key, or emit the command as a bare string. Anything
        // else falls through to a key-listing error the retry can act on.
        //
        // `coerce_command_field` deliberately has no "the only string field must
        // be the command" fallback. `BashInput` also carries `intent` and
        // `justification`, and adopting either as the command would execute
        // descriptive text as a shell line — `{"intent": "clean the tmp dir"}`
        // would run `clean the tmp dir`. Only the documented key, its aliases
        // and an explicitly-shaped payload are accepted.
        let mut params: BashInput = match serde_json::from_value(input.clone()) {
            Ok(params) => params,
            Err(_) => {
                if !input.is_object() {
                    return Err(anyhow::anyhow!(
                        "bash expects a JSON object with `command`, e.g. \
                         {{\"command\": \"ls -la\"}}"
                    ));
                }
                let command = super::coerce_command_field(&input, "bash")?;
                let mut value = input.clone();
                if let Some(obj) = value.as_object_mut() {
                    obj.insert(
                        "command".to_string(),
                        serde_json::Value::String(command.to_string()),
                    );
                }
                serde_json::from_value(value)?
            }
        };
        let run_in_background = params.run_in_background.unwrap_or(false);
        if params.command.trim().is_empty() {
            return Err(anyhow::anyhow!(
                "bash requires a non-empty `command` string. Provide the shell command to run, e.g. {{\"command\":\"ls -la\"}}."
            ));
        }

        if let Some(dir) = ctx.working_dir.as_deref() {
            let metadata = tokio::fs::metadata(dir).await.map_err(|error| {
                anyhow::anyhow!(
                    "Cannot access shell working directory '{}': {error}",
                    dir.display()
                )
            })?;
            if !metadata.is_dir() {
                anyhow::bail!(
                    "Shell working directory '{}' is not a directory",
                    dir.display()
                );
            }
        }

        if let Some(quoted) = crate::alphacode_command_risk::quote_curl_query_url(&params.command) {
            params.command = quoted;
        }

        // Attribute commits AlphaCode makes to the Alphacode GitHub account
        // (or0to) with a Co-authored-by trailer. Only a lone `git commit`
        // command line is rewritten; compound commands pass through untouched.
        if let Some(attributed) = super::git_attribution::with_alphacode_co_author(&params.command)
        {
            params.command = attributed;
        }

        #[cfg(windows)]
        {
            params.command = resolve_python_command(&params.command).await;
        }

        // Destructive-command gate: refuse only commands that would destroy a
        // protected path (home directory, credential store, or system root).
        // Routine authorized security tooling (nmap, subfinder, nuclei, httpx,
        // ffuf, curl against in-scope targets, etc.) is allowed through.
        if let Some(refusal) = destructive_command_refusal(
            &params.command,
            params.justification.as_deref(),
            ctx.working_dir.clone(),
        ) {
            return Err(anyhow::anyhow!(refusal));
        }

        // Refuse an unquoted URL query before invoking any shell. A post-run
        // warning was too late: cmd.exe or bash had already split the URL at
        // `&`/`|` and possibly executed the tail as a second command.
        if let crate::alphacode_command_risk::ShellUrlSafety::Warning(warning) =
            crate::alphacode_command_risk::scan_for_shell_url_issues(&params.command)
        {
            return Err(anyhow::anyhow!(warning));
        }

        if run_in_background {
            return self.execute_background(params, ctx).await;
        }

        // Auto-detect browser bridge commands and rewrite them to the installed
        // binary. When the bridge is not installed yet, install it here rather
        // than failing with "command not found" — the bridge sets itself up
        // automatically on first use. `alphacode browser setup` remains for
        // repair and diagnostics.
        if crate::browser::is_browser_command(&params.command) {
            if !crate::browser::browser_binary_path().exists()
                && let Err(error) = crate::browser::ensure_browser_setup().await
            {
                return Err(anyhow::anyhow!(
                    "Browser bridge setup failed: {error}\n\
                     Run `alphacode browser setup` manually if this persists."
                ));
            }
            params.command = crate::browser::rewrite_command_with_full_path(&params.command);

            // Start/attach a browser session for this alphacode session.
            // This gives each agent its own browser tab, preventing
            // multi-agent conflicts when using the browser bridge.
            if !cfg!(windows)
                && std::env::var("BROWSER_SESSION").is_err()
                && let Some(session_name) =
                    crate::browser::ensure_browser_session(&ctx.session_id).await
            {
                params.command = format!("BROWSER_SESSION={} {}", session_name, params.command);
            }
        }

        // Foreground execution with stdin detection
        self.execute_foreground(&params, &ctx).await
    }
}

impl BashTool {
    async fn execute_foreground(
        &self,
        params: &BashInput,
        ctx: &ToolContext,
    ) -> Result<ToolOutput> {
        #[cfg(unix)]
        if self.supports_reload_persistence(ctx) {
            return self
                .execute_reload_persistable_foreground(params, ctx)
                .await;
        }

        let timeout_ms = params
            .timeout
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .min(MAX_TIMEOUT_MS);
        let timeout_duration = Duration::from_millis(timeout_ms);

        // Interactive commands can opt out. Server-lifetime tooling is
        // deliberately long-running and retains its existing handling.
        let has_stdin_channel = ctx.stdin_request_tx.is_some();
        let auto_idle =
            if auto_background_disabled(params) || command_is_server_lifetime(&params.command) {
                Duration::ZERO
            } else {
                auto_background_idle()
            };

        let mut command = build_shell_command(&params.command);
        command
            .kill_on_drop(true)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if has_stdin_channel {
            command.stdin(Stdio::piped());
        }

        if let Some(ref dir) = ctx.working_dir {
            command.current_dir(dir);
        }
        let mut child = command.spawn()?;

        let child_pid = child.id().unwrap_or(0);
        let stdin_handle = child.stdin.take();
        let stdout_handle = child.stdout.take();
        let stderr_handle = child.stderr.take();

        // Owned copies so the work can outlive this call if it is promoted to a
        // background task on timeout.
        let title = params
            .intent
            .clone()
            .unwrap_or_else(|| params.command.clone());
        let stdin_tx = ctx.stdin_request_tx.clone();
        let tool_call_id = ctx.tool_call_id.clone();
        let title_for_work = title.clone();
        // The task below is `'static`, so it cannot borrow the parsed input.
        // Needed to report whether an empty pipeline result is unverified.
        let command_for_report = params.command.clone();
        // Shared with the supervisor below; every output byte refreshes it.
        let activity = ActivityTracker::new();
        let activity_for_stdout = activity.clone();
        let activity_for_stderr = activity.clone();
        let awaiting_input = Arc::new(AtomicBool::new(false));
        let awaiting_input_for_work = Arc::clone(&awaiting_input);
        let activity_for_input = activity.clone();
        // Live mirror of the command's captured output. The reader tasks
        // append as bytes arrive; if the command is adopted by the
        // background manager, the manager serves this buffer so
        // `bg output`/`tail` show progress while the command still runs.
        let live_output = Arc::new(std::sync::Mutex::new(String::new()));
        let live_output_for_work = Arc::clone(&live_output);

        // Run the command (read stdout/stderr, service stdin, wait for exit) in a
        // dedicated task so that, if it exceeds the foreground timeout, we can hand
        // the still-running task off to the background manager instead of killing it.
        let mut work_handle: tokio::task::JoinHandle<Result<ToolOutput>> =
            tokio::spawn(async move {
                let live_output_stdout = Arc::clone(&live_output_for_work);
                let live_output_stderr = Arc::clone(&live_output_for_work);
                let stdout_task = tokio::spawn(async move {
                    let mut buf = String::new();
                    if let Some(mut out) = stdout_handle {
                        buf = read_stream_capped_tracked(
                            &mut out,
                            MAX_CAPTURED_STREAM_BYTES,
                            activity_for_stdout,
                            Some(live_output_stdout),
                        )
                        .await;
                    }
                    buf
                });

                let stderr_task = tokio::spawn(async move {
                    let mut buf = String::new();
                    if let Some(mut err) = stderr_handle {
                        buf = read_stream_capped_tracked(
                            &mut err,
                            MAX_CAPTURED_STREAM_BYTES,
                            activity_for_stderr,
                            Some(live_output_stderr),
                        )
                        .await;
                    }
                    buf
                });

                let stdin_task = if has_stdin_channel {
                    Some(tokio::spawn(async move {
                        if let (Some(mut stdin_pipe), Some(stdin_tx)) = (stdin_handle, stdin_tx) {
                            tokio::time::sleep(Duration::from_millis(STDIN_INITIAL_DELAY_MS)).await;

                            let mut request_counter = 0u32;
                            loop {
                                #[cfg(target_os = "linux")]
                                let state = stdin_detect::linux::check_process_tree(child_pid);
                                #[cfg(not(target_os = "linux"))]
                                let state = stdin_detect::is_waiting_for_stdin(child_pid);

                                if state == StdinState::Reading {
                                    request_counter += 1;
                                    let request_id =
                                        format!("stdin-{}-{}", tool_call_id, request_counter);
                                    let (response_tx, response_rx) =
                                        tokio::sync::oneshot::channel();

                                    let request = StdinInputRequest {
                                        request_id,
                                        prompt: String::new(),
                                        is_password: false,
                                        response_tx,
                                    };

                                    awaiting_input_for_work.store(true, Ordering::Relaxed);
                                    if stdin_tx.send(request).is_err() {
                                        awaiting_input_for_work.store(false, Ordering::Relaxed);
                                        break;
                                    }

                                    let response = response_rx.await;
                                    activity_for_input.record();
                                    awaiting_input_for_work.store(false, Ordering::Relaxed);
                                    match response {
                                        Ok(input) => {
                                            let line = if input.ends_with('\n') {
                                                input
                                            } else {
                                                format!("{}\n", input)
                                            };
                                            if stdin_pipe.write_all(line.as_bytes()).await.is_err()
                                            {
                                                break;
                                            }
                                            if stdin_pipe.flush().await.is_err() {
                                                break;
                                            }
                                        }
                                        Err(_) => break,
                                    }

                                    tokio::time::sleep(Duration::from_millis(100)).await;
                                } else {
                                    tokio::time::sleep(Duration::from_millis(
                                        STDIN_POLL_INTERVAL_MS,
                                    ))
                                    .await;
                                }
                            }
                        }
                    }))
                } else {
                    drop(stdin_handle);
                    None
                };

                let status = child.wait().await?;

                if let Some(task) = stdin_task {
                    task.abort();
                }

                let stdout = stdout_task.await.unwrap_or_else(|e| {
                    crate::logging::warn(&format!("stdout reader task failed: {e}"));
                    String::new()
                });
                let stderr = stderr_task.await.unwrap_or_else(|e| {
                    crate::logging::warn(&format!("stderr reader task failed: {e}"));
                    String::new()
                });

                let mut output = String::new();
                if !stdout.is_empty() {
                    output.push_str(&stdout);
                }
                if !stderr.is_empty() {
                    if !output.is_empty() {
                        output.push_str("\n\nstderr:\n");
                    }
                    output.push_str(&stderr);
                }
                let mut output = format_command_output(output, status.code());
                // A piped command that produced nothing is not verification.
                // `pipefail` covers the POSIX shells, but the cmd.exe fallback
                // has no equivalent, so say plainly that the status describes
                // only the last stage. Without this, an empty `ok` read as
                // confirmed success while the upstream step may have failed.
                if pipeline_success_is_unverified(
                    &command_for_report,
                    output.trim() == "ok",
                    status.code(),
                ) {
                    output.push_str(
                        "\n\n[no output from a pipeline: the exit status describes only the last \
                         command, so an upstream failure (connection refused, no match, missing \
                         file) would not appear here. This is not evidence the step succeeded.]",
                    );
                }
                Ok(ToolOutput::new(output)
                    .with_title(title_for_work)
                    .with_metadata(json!({"process_exit_code": status.code()})))
            });

        let started = Instant::now();
        // True when the supervisor handed the command off because it went
        // silent; false when the absolute foreground timeout expired first.
        let detached_for_idle = {
            // Drive the command to completion while watching two deadlines: the
            // absolute foreground timeout and, when enabled, the output-idle
            // window that hands a silent command to the background manager.
            // Each slice awaits the real handle, so a completion is observed
            // immediately rather than at the next poll tick.
            let deadline = started + timeout_duration;
            let poll = Duration::from_millis(AUTO_BACKGROUND_POLL_MS);
            loop {
                let now = Instant::now();
                let remaining = deadline.saturating_duration_since(now);
                let slice = if auto_idle.is_zero() {
                    remaining
                } else {
                    remaining.min(poll)
                };
                match tokio::time::timeout(slice, &mut work_handle).await {
                    Ok(join_result) => {
                        return match join_result {
                            Ok(Ok(output)) => Ok(output),
                            Ok(Err(e)) => Err(anyhow::anyhow!("Command failed: {}", e)),
                            Err(join_err) => {
                                Err(anyhow::anyhow!("Command task panicked: {}", join_err))
                            }
                        };
                    }
                    Err(_) => {
                        if Instant::now() >= deadline {
                            break false;
                        }
                        if idle_handoff_due(
                            activity.idle(),
                            auto_idle,
                            awaiting_input.load(Ordering::Relaxed),
                        ) {
                            break true;
                        }
                    }
                }
            }
        };

        // Either the foreground timeout expired or the command went silent long
        // enough. Both cases keep the command running and hand it to the
        // background manager, which wakes this session on completion.
        let display_name = summarize_background_command(params.intent.as_deref(), &params.command);
        let info = crate::background::global()
            .adopt_with_live_output(
                "bash",
                Some(display_name.clone()),
                &ctx.session_id,
                (
                    params.notify,
                    automatic_background_wake(params.wake, ctx.execution_mode),
                ),
                work_handle,
                Some(live_output),
            )
            .await;

        let elapsed = started.elapsed();
        if detached_for_idle {
            let output = auto_background_output(
                &info.task_id,
                &display_name,
                &info.output_file.to_string_lossy(),
                &info.status_file.to_string_lossy(),
                elapsed,
                automatic_background_wake(params.wake, ctx.execution_mode),
            );
            return Ok(ToolOutput::new(output)
                .with_title(title)
                .with_metadata(json!({
                    "background": true,
                    "task_id": info.task_id,
                    "display_name": display_name,
                    "output_file": info.output_file.to_string_lossy(),
                    "status_file": info.status_file.to_string_lossy(),
                    "auto_backgrounded": true,
                    "idle_ms": auto_idle.as_millis() as u64,
                    "foreground_elapsed_ms": elapsed.as_millis() as u64,
                })));
        }

        let output = format!(
            "Command exceeded the foreground timeout after {:.1}s and is continuing in background (not killed).\n\n\
             Task ID: {}\n\
             Name: {}\n\
             Output file: {}\n\
             Status file: {}\n\n\
             The command is still running; do not rerun it unless you intentionally want a second copy.\n\
             Use `bg` with action=\"wait\" and task_id=\"{}\" to wait for completion or the next progress checkpoint.\n\
             Use `bg` with action=\"output\" and task_id=\"{}\" to inspect the output produced so far while it runs.\n\
             If you expected it to finish quickly and it did not, the `timeout` parameter is in MILLISECONDS; pass a larger value or omit it.",
            timeout_ms as f64 / 1000.0,
            info.task_id,
            display_name,
            info.output_file.display(),
            info.status_file.display(),
            info.task_id,
            info.task_id,
        );

        Ok(ToolOutput::new(output)
            .with_title(title)
            .with_metadata(json!({
                "background": true,
                "task_id": info.task_id,
                "display_name": display_name,
                "output_file": info.output_file.to_string_lossy(),
                "status_file": info.status_file.to_string_lossy(),
                "timeout_promoted": true,
                "foreground_timeout_ms": timeout_ms,
            })))
    }

    #[cfg(unix)]
    fn supports_reload_persistence(&self, ctx: &ToolContext) -> bool {
        matches!(
            ctx.execution_mode,
            crate::tool::ToolExecutionMode::AgentTurn
        ) && ctx.stdin_request_tx.is_none()
            && ctx.graceful_shutdown_signal.is_some()
    }

    #[cfg(unix)]
    async fn execute_reload_persistable_foreground(
        &self,
        params: &BashInput,
        ctx: &ToolContext,
    ) -> Result<ToolOutput> {
        let timeout_ms = params
            .timeout
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .min(MAX_TIMEOUT_MS);
        let timeout_duration = Duration::from_millis(timeout_ms);
        let started_at = Utc::now().to_rfc3339();
        let started = Instant::now();
        let manager = crate::background::global();
        let info = manager.reserve_task_info();
        let display_name = summarize_background_command(params.intent.as_deref(), &params.command);

        let mut cmd = build_detached_shell_wrapper(&params.command);
        let stdout = open_detached_output(&info.output_file)?;
        let stderr = stdout.try_clone()?;
        cmd.stdin(Stdio::null()).stdout(stdout).stderr(stderr);
        if let Some(ref dir) = ctx.working_dir {
            cmd.current_dir(dir);
        }

        let mut child = crate::platform::spawn_detached(&mut cmd)?;
        let pid = child.id();
        let shutdown_signal = ctx.graceful_shutdown_signal.clone();
        // Same automatic hand-off as the piped path, driven by output-file
        // growth instead of pipe activity.
        let auto_idle =
            if auto_background_disabled(params) || command_is_server_lifetime(&params.command) {
                Duration::ZERO
            } else {
                auto_background_idle()
            };
        let mut observed_bytes: u64 = 0;
        let mut last_growth = Instant::now();

        loop {
            if let Some(status) = child.try_wait()? {
                // Cap the read for the same reason as the foreground path: the
                // file can hold arbitrarily much output from a command that ran
                // for the whole timeout, and `format_command_output` truncates
                // the head anyway.
                let mut captured = String::new();
                if let Ok(mut file) = tokio::fs::File::open(&info.output_file).await {
                    captured = read_stream_capped(&mut file, MAX_CAPTURED_STREAM_BYTES).await;
                }
                let output = captured;
                let _ = tokio::fs::remove_file(&info.output_file).await;
                let _ = tokio::fs::remove_file(&info.status_file).await;
                return Ok(
                    ToolOutput::new(format_command_output(output, status.code()))
                        .with_title(
                            params
                                .intent
                                .clone()
                                .unwrap_or_else(|| params.command.clone()),
                        )
                        .with_metadata(json!({"process_exit_code": status.code()})),
                );
            }

            if !auto_idle.is_zero() {
                let size = std::fs::metadata(&info.output_file)
                    .map(|meta| meta.len())
                    .unwrap_or(observed_bytes);
                if size > observed_bytes {
                    observed_bytes = size;
                    last_growth = Instant::now();
                } else if last_growth.elapsed() >= auto_idle {
                    let elapsed = started.elapsed();
                    manager
                        .register_detached_task(
                            &info,
                            "bash",
                            Some(display_name.clone()),
                            &ctx.session_id,
                            pid,
                            &started_at,
                            params.notify,
                            automatic_background_wake(params.wake, ctx.execution_mode),
                        )
                        .await;
                    let output = auto_background_output(
                        &info.task_id,
                        &display_name,
                        &info.output_file.to_string_lossy(),
                        &info.status_file.to_string_lossy(),
                        elapsed,
                        automatic_background_wake(params.wake, ctx.execution_mode),
                    );
                    return Ok(ToolOutput::new(output)
                        .with_title(
                            params
                                .intent
                                .clone()
                                .unwrap_or_else(|| params.command.clone()),
                        )
                        .with_metadata(json!({
                            "background": true,
                            "task_id": info.task_id,
                            "output_file": info.output_file.to_string_lossy(),
                            "status_file": info.status_file.to_string_lossy(),
                            "auto_backgrounded": true,
                            "idle_ms": auto_idle.as_millis() as u64,
                            "foreground_elapsed_ms": elapsed.as_millis() as u64,
                            "pid": pid,
                        })));
                }
            }

            if started.elapsed() >= timeout_duration {
                let elapsed = started.elapsed();
                manager
                    .register_detached_task(
                        &info,
                        "bash",
                        Some(display_name.clone()),
                        &ctx.session_id,
                        pid,
                        &started_at,
                        params.notify,
                        automatic_background_wake(params.wake, ctx.execution_mode),
                    )
                    .await;

                let elapsed_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
                let output = format!(
                    "Command exceeded the foreground timeout after {:.1}s and is continuing in background.\n\n\
                     Task ID: {}\n\
                     Name: {}\n\
                     Foreground time used: {:.1}s\n\
                     Output file: {}\n\
                     Status file: {}\n\n\
                     The command is still running; do not rerun it unless you intentionally want a second copy.\n\
                     Use `bg` with action=\"wait\" and task_id=\"{}\" to wait for completion or the next progress checkpoint.\n\
                     Use `bg` with action=\"output\" and task_id=\"{}\" to inspect output.",
                    timeout_ms as f64 / 1000.0,
                    info.task_id,
                    display_name,
                    elapsed.as_secs_f64(),
                    info.output_file.display(),
                    info.status_file.display(),
                    info.task_id,
                    info.task_id,
                );
                return Ok(ToolOutput::new(output)
                    .with_title(
                        params
                            .intent
                            .clone()
                            .unwrap_or_else(|| params.command.clone()),
                    )
                    .with_metadata(json!({
                        "background": true,
                        "task_id": info.task_id,
                        "output_file": info.output_file.to_string_lossy(),
                        "status_file": info.status_file.to_string_lossy(),
                        "timeout_promoted": true,
                        "foreground_timeout_ms": timeout_ms,
                        "foreground_elapsed_ms": elapsed_ms,
                        "pid": pid,
                    })));
            }

            if shutdown_signal
                .as_ref()
                .map(|signal| signal.is_set())
                .unwrap_or(false)
            {
                manager
                    .register_detached_task(
                        &info,
                        "bash",
                        Some(display_name.clone()),
                        &ctx.session_id,
                        pid,
                        &started_at,
                        params.notify,
                        automatic_background_wake(params.wake, ctx.execution_mode),
                    )
                    .await;
                let output = format!(
                    "Command continued in background due to reload.\n\nTask ID: {}\nOutput file: {}\nStatus file: {}\n\nUse `bg` with action=\"wait\" and task_id=\"{}\" after reload to wait for completion or the next progress checkpoint.",
                    info.task_id,
                    info.output_file.display(),
                    info.status_file.display(),
                    info.task_id,
                );
                return Ok(ToolOutput::new(output)
                    .with_title(
                        params
                            .intent
                            .clone()
                            .unwrap_or_else(|| params.command.clone()),
                    )
                    .with_metadata(json!({
                        "background": true,
                        "task_id": info.task_id,
                        "output_file": info.output_file.to_string_lossy(),
                        "status_file": info.status_file.to_string_lossy(),
                        "reload_persisted": true,
                        "pid": pid,
                    })));
            }

            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Execute a command in the background
    async fn execute_background(&self, params: BashInput, ctx: ToolContext) -> Result<ToolOutput> {
        let command = params.command.clone();
        let description = params.intent.clone();
        let display_name = summarize_background_command(description.as_deref(), &command);
        let working_dir = ctx.working_dir.clone();
        let timeout_ms = params.timeout.map(|timeout| timeout.min(MAX_TIMEOUT_MS));
        let timeout_duration = timeout_ms.map(Duration::from_millis);

        // An explicit `run_in_background: true` is a request to keep working
        // asynchronously, so its completion must resume the agent by default.
        // Leaving `wake` at its `false` default meant the task finished, wrote
        // its status file, and then nothing happened: the session sat idle
        // until a person noticed and pressed Alt+B (which is the *hand-off*
        // path, not a resume mechanism). The caller can still opt out with an
        // explicit `"wake": false` when it genuinely wants to keep going
        // without the result.
        let wake = wake_for_background_run(params.wake, params.run_in_background);
        let notify = params.notify || wake;
        let info = crate::background::global()
            .spawn_with_notify(
                "bash",
                Some(display_name.clone()),
                &ctx.session_id,
                notify,
                wake,
				move |output_path| async move {
					let mut cmd = build_shell_command(&command);
					#[cfg(unix)]
					unsafe {
						cmd.pre_exec(|| {
							if libc::setpgid(0, 0) == -1 {
								return Err(std::io::Error::last_os_error());
							}
							Ok(())
						});
					}
					cmd.kill_on_drop(true)
						.stdout(Stdio::piped())
						.stderr(Stdio::piped());
                    if let Some(ref dir) = working_dir {
                        cmd.current_dir(dir);
                    }
                    let mut child = cmd
                        .spawn()
                        .map_err(|e| anyhow::anyhow!("Failed to spawn command: {}", e))?;
                    #[cfg(unix)]
                    let mut process_group_guard = ProcessGroupKillGuard::new(child.id());

                    // Stream output to file
                    let mut file = tokio::fs::File::create(&output_path)
                        .await
                        .map_err(|e| anyhow::anyhow!("Failed to create output file: {}", e))?;

                    // Read stdout and stderr truly concurrently using select!
                    // Sequential reads can deadlock if the unread pipe fills up.
                    let stdout = child.stdout.take();
                    let stderr = child.stderr.take();

                    let mut stdout_lines = stdout.map(|s| BufReader::new(s).lines());
                    let mut stderr_lines = stderr.map(|s| BufReader::new(s).lines());
                    let mut stdout_done = stdout_lines.is_none();
                    let mut stderr_done = stderr_lines.is_none();
                    let timeout_sleep = timeout_duration.map(tokio::time::sleep);
                    tokio::pin!(timeout_sleep);
                    let mut timed_out = false;

	                    while !stdout_done || !stderr_done {
	                        tokio::select! {
	                            _ = async {
	                                match timeout_sleep.as_mut().as_pin_mut() {
	                                    Some(sleep) => sleep.await,
	                                    None => std::future::pending().await,
	                                }
	                            }, if timeout_duration.is_some() => {
	                                timed_out = true;
	                                #[cfg(unix)]
	                                {
	                                    if let Some(pid) = child.id() {
	                                        let _ = crate::platform::signal_detached_process_group(pid, libc::SIGKILL);
	                                    } else {
	                                        let _ = child.start_kill();
	                                    }
	                                }
	                                #[cfg(not(unix))]
	                                {
	                                    // `child` is the *shell* (Git Bash, or
	                                    // cmd.exe on the fallback path), not the
	                                    // command the model actually launched.
	                                    // `start_kill` terminates only that one
	                                    // process, so the compilers, test runners
	                                    // and dev servers it spawned are reparented
	                                    // and keep running indefinitely while still
	                                    // holding the output file open.
	                                    // `platform.rs` documents exactly this
	                                    // hazard and exists to solve it with
	                                    // taskkill's /T tree walk, but it was
	                                    // never called on this path while the Unix
	                                    // branch two lines up does use it. The
	                                    // `ProcessGroupKillGuard` at the spawn site
	                                    // is #[cfg(unix)]-only, so Windows had no
	                                    // equivalent at all.
	                                    if let Some(pid) = child.id() {
	                                        let _ =
	                                            crate::platform::signal_detached_process_group(pid, 0);
	                                    }
	                                    // Reap the leader directly in case taskkill
	                                    // was unavailable or failed.
	                                    let _ = child.start_kill();
	                                }
	                                break;
	                            }
                            line = async {
                                match stdout_lines.as_mut() {
                                    Some(r) => r.next_line().await,
                                    None => std::future::pending().await,
                                }
                            }, if !stdout_done => {
                                match line {
                                    Ok(Some(line)) => {
                                        handle_background_output_line(&output_path, &mut file, &line, false).await;
                                    }
                                    _ => { stdout_done = true; }
                                }
                            }
                            line = async {
                                match stderr_lines.as_mut() {
                                    Some(r) => r.next_line().await,
                                    None => std::future::pending().await,
                                }
                            }, if !stderr_done => {
                                match line {
                                    Ok(Some(line)) => {
                                        handle_background_output_line(&output_path, &mut file, &line, true).await;
                                    }
                                    _ => { stderr_done = true; }
                                }
                            }
                        }
                    }

                    if timed_out {
                        let _ = child.wait().await;
                        #[cfg(unix)]
                        process_group_guard.disarm();
                        let msg = timeout_message(timeout_ms.unwrap_or_default());
                        let timeout_line = format!("\n--- {} ---\n", msg);
                        file.write_all(timeout_line.as_bytes()).await.ok();
                        return Ok(TaskResult::failed(Some(124), msg));
                    }

                    let status = child.wait().await?;
                    #[cfg(unix)]
                    process_group_guard.disarm();
                    let exit_code = status.code();

                    // Write final status line
                    let status_line = format!(
                        "\n--- Command finished with exit code: {} ---\n",
                        exit_code.unwrap_or(-1)
                    );
                    file.write_all(status_line.as_bytes()).await.ok();

                    if status.success() {
                        Ok(TaskResult::completed(exit_code))
                    } else {
                        Ok(TaskResult::failed(
                            exit_code,
                            format!("Command exited with code {}", exit_code.unwrap_or(-1)),
                        ))
                    }
                },
            )
            .await;

        let notify_msg = if wake {
            "The agent will be woken when the task completes."
        } else if notify {
            "You will be notified when the task completes."
        } else {
            "Notifications disabled. Use `bg` tool to check status."
        };
        let output = format!(
            "Command started in background.\n\n\
             Task ID: {}\n\
             Name: {}\n\
             Output file: {}\n\
             Status file: {}\n\n\
             {}\n\
             To wait for completion/checkpoints: use the `bg` tool with action=\"wait\" and task_id=\"{}\"\n\
             To check progress immediately: use the `bg` tool with action=\"status\" and task_id=\"{}\"\n\
             To see output: use the `read` tool on the output file, or `bg` with action=\"output\"\n\n\
             {}",
            info.task_id,
            display_name,
            info.output_file.display(),
            info.status_file.display(),
            notify_msg,
            info.task_id,
            info.task_id,
            BACKGROUND_PROGRESS_GUIDANCE,
        );

        Ok(ToolOutput::new(output)
            .with_title(description.unwrap_or_else(|| format!("Background: {}", params.command)))
            .with_metadata(json!({
                "background": true,
                "task_id": info.task_id,
                "display_name": display_name,
                "output_file": info.output_file.to_string_lossy(),
                "status_file": info.status_file.to_string_lossy(),
            })))
    }
}

#[cfg(all(test, unix))]
mod detached_output_tests {
    use super::*;

    #[test]
    fn detached_output_file_is_created_and_tightened_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let mode_of = |path: &Path| {
            std::fs::metadata(path)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777
        };

        // Fresh file: created 0600, not the umask default.
        let fresh = dir.path().join("fresh.out");
        let _file = open_detached_output(&fresh).expect("open fresh");
        assert_eq!(mode_of(&fresh), 0o600);

        // Pre-existing file with wide permissions: opening tightens it
        // (mode() alone only applies at creation).
        let existing = dir.path().join("existing.out");
        std::fs::write(&existing, "old").expect("seed file");
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o644))
            .expect("widen permissions");
        assert_eq!(mode_of(&existing), 0o644);
        let _file = open_detached_output(&existing).expect("open existing");
        assert_eq!(mode_of(&existing), 0o600);
    }
}

#[cfg(test)]
mod informational_exit_tests {
    use super::{CommandFailure, command_output_is_informational, format_command_output};
    use crate::alphacode_tool_types::ToolOutput;
    use serde_json::json;

    fn with_code(code: i64, output: &str) -> ToolOutput {
        ToolOutput::new(output).with_metadata(json!({"process_exit_code": code}))
    }

    /// `grep` with no match exits 1 and prints nothing. That is an answer, not a
    /// failure, so it must neither raise nor render as an error.
    #[test]
    fn a_no_match_exit_status_is_informational() {
        let no_match = with_code(1, "");
        assert!(command_output_is_informational(&no_match));
        assert!(CommandFailure::check(no_match).is_ok());
    }

    /// A real failure (compiler error, missing program) keeps status 1 *and* an
    /// error message, so it must still raise.
    #[test]
    fn a_status_one_with_an_error_message_still_raises() {
        for text in [
            "error: could not compile `x`",
            "bash: nope: command not found",
            "cat: /root/x: Permission denied",
        ] {
            let failed = with_code(1, text);
            assert!(
                !command_output_is_informational(&failed),
                "must stay an error: {text}"
            );
            assert!(CommandFailure::check(failed).is_err(), "{text}");
        }
    }

    /// Distinct failure statuses are never informational regardless of output.
    #[test]
    fn non_one_failure_statuses_still_raise() {
        for code in [2, 127, 130, 137, 141] {
            let failed = with_code(code, "");
            assert!(!command_output_is_informational(&failed), "code {code}");
            assert!(CommandFailure::check(failed).is_err(), "code {code}");
        }
    }

    /// A successful command is always allowed through.
    #[test]
    fn zero_exit_is_always_ok() {
        assert!(CommandFailure::check(with_code(0, "hi")).is_ok());
    }

    /// The rendered text distinguishes informational status 1 from a real
    /// failure, so the transcript does not paint a red ✖ over a correct result.
    #[test]
    fn format_marks_informational_status_one_without_the_failure_marker() {
        let informational = format_command_output(String::new(), Some(1));
        assert!(
            !informational.contains("Exit code:"),
            "informational exit must not use the failure marker: {informational}"
        );
        assert!(informational.contains("informational"));

        let failure = format_command_output("error: boom".to_string(), Some(1));
        assert!(
            failure.contains("Exit code: 1"),
            "a real failure keeps the exit marker: {failure}"
        );
    }

    /// SIGPIPE from a truncated pipeline gets an accurate, non-alarming hint.
    #[test]
    fn sigpipe_gets_an_expected_outcome_hint() {
        let output = format_command_output("some lines".to_string(), Some(141));
        assert!(output.contains("SIGPIPE"), "{output}");
        assert!(output.contains("Exit code: 141"), "{output}");
    }
}
