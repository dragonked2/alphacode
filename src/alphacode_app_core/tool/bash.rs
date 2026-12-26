use super::{StdinInputRequest, Tool, ToolContext, ToolExecutionClass, ToolOutput};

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
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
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
/// Retained log budget for one background shell task.
const MAX_BACKGROUND_LOG_BYTES: u64 = 8 * 1024 * 1024;
const MAX_BACKGROUND_LINE_BYTES: usize = 256 * 1024;

/// Read one line while bounding temporary memory. An oversized line is drained
/// through its newline so the child can keep writing without blocking pipes.
async fn next_background_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
) -> std::io::Result<Option<String>> {
    let mut kept = Vec::new();
    let mut truncated = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if kept.is_empty() && !truncated {
                return Ok(None);
            }
            break;
        }
        let through_newline = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        let room = MAX_BACKGROUND_LINE_BYTES.saturating_sub(kept.len());
        let copy_len = room.min(through_newline);
        kept.extend_from_slice(&available[..copy_len]);
        truncated |= copy_len < through_newline;
        let finished = available[..through_newline].last() == Some(&b'\n');
        reader.consume(through_newline);
        if finished {
            break;
        }
    }
    let mut line = String::from_utf8_lossy(&kept).into_owned();
    while line.ends_with('\n') || line.ends_with('\r') {
        line.pop();
    }
    if truncated {
        line.push_str(" …[line truncated at 256 KiB]");
    }
    Ok(Some(line))
}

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
const BASH_TOOL_DESCRIPTION: &str = "Run a shell command (bash). Use POSIX syntax and forward slashes for paths. Quote the entire URL as one argument when it contains query parameters or shell characters, e.g. `curl \"https://example.test/path?a=1&b=2\"`; do not split an ampersand query across shell arguments. Use `webfetch` for simple read-only page fetches. Primary tool for builds, tests, git, and system inspection. Pick the smallest command that answers the question, then inspect the output. Never claim a command succeeded unless you saw it succeed. Run `git commit` as its own command (no && chains or pipes) so the co-author attribution trailer can be appended. A command that goes silent for a sustained stretch is moved to the background automatically (not killed): you receive a task id, the output it produces stays readable with the `bg` tool while it runs, and the session wakes on completion. Pass \"auto_background\": false to keep a command in the foreground.";
#[cfg(windows)]
const WINDOWS_SHELL_TOOL_DESCRIPTION: &str = "Run commands in Git Bash using POSIX syntax and forward slashes. Quote the entire URL as one argument when it contains query parameters or shell characters, e.g. `curl \"https://example.test/path?a=1&b=2\"`; do not split an ampersand query across shell arguments. Use `webfetch` for simple read-only page fetches. For native Windows Python scripts, use C:/Users/... paths, not /c/Users/...; convert with cygpath -m and check files exist. Never use cmd.exe or PowerShell syntax directly; use a wrapper script for PowerShell APIs. Prefer small, targeted commands and inspect their output before claiming success. Run `git commit` as its own command (no chains or pipes) so attribution can be appended. Silent commands may move to the background: inspect their task id with bg and await completion. Set auto_background to false to keep a command in the foreground.";
#[cfg(windows)]
const WINDOWS_CMD_SHELL_TOOL_DESCRIPTION: &str = "Run a shell command. Git Bash is not installed, so commands execute in cmd.exe. Use Windows syntax (dir, copy, del, type); POSIX utilities and pipelines may not be available. Quote URLs containing query parameters, especially `&` or `|`, with double quotes; unquoted URL operators are rejected before execution. cmd.exe also expands `%NAME%` inside double quotes, so use Git Bash or pass such URLs through a PowerShell variable. Use `webfetch` for HTTP reads. For PowerShell-specific APIs, prefix with: powershell -NoProfile -Command '...'. This is your primary tool for local Windows commands. Always include error handling and use appropriate timeouts. Prefer targeted commands over full output. Run `git commit` as its own command (no && chains or pipes) so the co-author attribution trailer can be appended. A command that goes silent for a sustained stretch is moved to the background automatically (not killed): you receive a task id, the output it produces stays readable with the `bg` tool while it runs, and the session wakes on completion. Pass \"auto_background\": false to keep a command in the foreground.";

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

/// Tracks output activity and explicit progress markers independently.
///
/// All clones share one origin instant, so a reader task and the supervisor
/// measuring the same tracker compare against the same clock rather than two
/// `Instant`s taken microseconds apart.
#[derive(Clone)]
struct ActivityTracker {
    origin: Instant,
    last_activity_ms: Arc<AtomicU64>,
    last_heartbeat_ms: Arc<AtomicU64>,
}

impl ActivityTracker {
    fn new() -> Self {
        Self {
            origin: Instant::now(),
            last_activity_ms: Arc::new(AtomicU64::new(0)),
            last_heartbeat_ms: Arc::new(AtomicU64::new(0)),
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

    fn heartbeat_lines(&self, carry: &mut String, chunk: &str) {
        const MARKERS: [&str; 2] = ["ALPHACODE_PROGRESS", "ALPHACODE_CHECKPOINT"];
        let mut scan = std::mem::take(carry);
        scan.push_str(chunk);
        if MARKERS.iter().any(|marker| scan.contains(marker)) {
            self.last_heartbeat_ms
                .store(self.origin.elapsed().as_millis() as u64, Ordering::Relaxed);
        }
        let keep = MARKERS
            .iter()
            .map(|marker| marker.len().saturating_sub(1))
            .max()
            .unwrap_or(0);
        let start = scan.len().saturating_sub(keep);
        let mut boundary = start;
        while boundary < scan.len() && !scan.is_char_boundary(boundary) {
            boundary += 1;
        }
        carry.push_str(&scan[boundary..]);
    }

    fn heartbeat_idle(&self) -> Option<Duration> {
        let last = self.last_heartbeat_ms.load(Ordering::Relaxed);
        if last == 0 {
            return None;
        }
        let now = self.origin.elapsed().as_millis() as u64;
        Some(Duration::from_millis(now.saturating_sub(last)))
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
    let mut heartbeat_carry = String::new();
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(read) => {
                activity.record();
                let heartbeat_text = String::from_utf8_lossy(&chunk[..read]);
                activity.heartbeat_lines(&mut heartbeat_carry, &heartbeat_text);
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
    retained_bytes: &mut u64,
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
            write_background_log_line(file, retained_bytes, &warning).await;
        }
    }

    let rendered = if stderr {
        format!("[stderr] {}\n", raw_line)
    } else {
        format!("{}\n", raw_line)
    };
    write_background_log_line(file, retained_bytes, &rendered).await;
}

async fn write_background_log_line(
    file: &mut tokio::fs::File,
    retained_bytes: &mut u64,
    rendered: &str,
) {
    if *retained_bytes < MAX_BACKGROUND_LOG_BYTES {
        let marker = b"\n[alphacode: background output truncated at 8 MiB]\n";
        let content_limit = MAX_BACKGROUND_LOG_BYTES.saturating_sub(marker.len() as u64);
        let keep_budget = content_limit.saturating_sub(*retained_bytes) as usize;
        let mut keep = rendered.len().min(keep_budget);
        while !rendered.is_char_boundary(keep) {
            keep = keep.saturating_sub(1);
        }
        file.write_all(&rendered.as_bytes()[..keep]).await.ok();
        *retained_bytes += keep as u64;
        if keep < rendered.len() {
            let _ = file.write_all(marker).await;
            *retained_bytes = MAX_BACKGROUND_LOG_BYTES;
        }
    }
    file.flush().await.ok();
}

/// Marker proving a scratch directory was created and is managed by
/// this tool. Cleanup only ever runs inside a marked directory, so a
/// user's own `tmp/` contents are never deletion candidates.
const SCRATCH_MANAGED_MARKER: &str = ".alphacode-managed";
/// Managed workspace scratch entries older than this are pruned.
const SCRATCH_MAX_AGE: Duration = Duration::from_secs(14 * 24 * 60 * 60);
/// Bounded cleanup: at most this many top-level entries are scanned
/// and this many removed per prune, so a huge scratch tree can never
/// stall a shell launch.
const SCRATCH_PRUNE_SCAN_LIMIT: usize = 512;
const SCRATCH_PRUNE_DELETE_LIMIT: usize = 128;

/// Choose the scratch directory for a tool shell, in priority order:
///
/// 1. `$ALPHACODE_SCRATCH_DIR` (a relative value is pinned to the
///    workspace instead of the process cwd, which may differ);
/// 2. workspace-local `tmp/.alphacode-scratch/` when
///    `$ALPHACODE_SCRATCH_WORKSPACE_TMP` opts in — persistent and
///    beside the work, but opt-in because creating `tmp/` in every
///    repository by default pollutes checkouts and the command-risk
///    gate derives the scratch root from the environment/home path;
/// 3. the persistent disk-backed `<alphacode home>/scratch` default
///    (never the system temp dir, which may be RAM-backed or reaped).
///
/// Returns the path plus whether it is the managed workspace scratch
/// (marker + bounded cleanup apply only there).
fn scratch_dir_candidate(
    env_scratch: Option<std::path::PathBuf>,
    workspace_tmp_opt_in: bool,
    working_dir: Option<&Path>,
    home_scratch: Option<std::path::PathBuf>,
) -> Option<(std::path::PathBuf, bool)> {
    if let Some(dir) = env_scratch {
        let dir = if dir.is_relative() {
            match working_dir {
                Some(workspace) => workspace.join(dir),
                None => dir,
            }
        } else {
            dir
        };
        return Some((dir, false));
    }
    if workspace_tmp_opt_in && let Some(workspace) = working_dir {
        return Some((workspace.join("tmp").join(".alphacode-scratch"), true));
    }
    home_scratch.map(|dir| (dir, false))
}

/// Bounded cleanup of a managed scratch directory: removes top-level
/// entries older than `max_age`, never follows symlinks, never touches
/// the marker/`.gitignore`, and does nothing at all unless the managed
/// marker is present. Returns how many entries were removed.
fn prune_managed_scratch(dir: &Path, now: std::time::SystemTime, max_age: Duration) -> usize {
    if !dir.join(SCRATCH_MANAGED_MARKER).is_file() {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.take(SCRATCH_PRUNE_SCAN_LIMIT) {
        if removed >= SCRATCH_PRUNE_DELETE_LIMIT {
            break;
        }
        let Ok(entry) = entry else { continue };
        let name = entry.file_name();
        if name == SCRATCH_MANAGED_MARKER || name == ".gitignore" {
            continue;
        }
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.file_type().is_symlink() {
            continue;
        }
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        if now.duration_since(modified).is_ok_and(|age| age > max_age) {
            let result = if metadata.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
            if result.is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

/// Prune at most once an hour per process; shell launches stay cheap.
fn maybe_prune_managed_scratch(dir: &Path) {
    static LAST_PRUNE_EPOCH_SECS: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now();
    let epoch_secs = now
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let last = LAST_PRUNE_EPOCH_SECS.load(Ordering::Relaxed);
    if epoch_secs.saturating_sub(last) < 3600 {
        return;
    }
    if LAST_PRUNE_EPOCH_SECS
        .compare_exchange(last, epoch_secs, Ordering::Relaxed, Ordering::Relaxed)
        .is_ok()
    {
        prune_managed_scratch(dir, now, SCRATCH_MAX_AGE);
    }
}

#[cfg(all(test, unix))]
fn tool_scratch_dir() -> Option<std::path::PathBuf> {
    tool_scratch_dir_for(None)
}

fn tool_scratch_dir_for(working_dir: Option<&Path>) -> Option<std::path::PathBuf> {
    let env_scratch = std::env::var_os("ALPHACODE_SCRATCH_DIR")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from);
    let workspace_tmp_opt_in =
        std::env::var("ALPHACODE_SCRATCH_WORKSPACE_TMP").is_ok_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        });
    let home_scratch = crate::storage::alphacode_dir()
        .ok()
        .map(|dir| dir.join("scratch"));
    let (dir, managed_workspace) = scratch_dir_candidate(
        env_scratch,
        workspace_tmp_opt_in,
        working_dir,
        home_scratch.clone(),
    )?;
    if crate::storage::ensure_dir(&dir).is_err() {
        // A read-only workspace must not lose scratch entirely.
        let fallback = home_scratch?;
        crate::storage::ensure_dir(&fallback).ok()?;
        return Some(fallback);
    }
    if managed_workspace {
        // Mark ownership before anything is written, and self-ignore
        // so scratch contents never show up as repository changes.
        // Existing files are left untouched.
        let marker = dir.join(SCRATCH_MANAGED_MARKER);
        if !marker.exists() {
            let _ = std::fs::write(
                &marker,
                "managed scratch; entries older than 14 days may be pruned\n",
            );
        }
        let gitignore = dir.join(".gitignore");
        if !gitignore.exists() {
            let _ = std::fs::write(&gitignore, "*\n");
        }
        maybe_prune_managed_scratch(&dir);
    }
    Some(dir)
}

#[cfg(test)]
mod scratch_tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn scratch_candidate_priority_and_workspace_pinning() {
        let workspace = Path::new("/work/project");
        let home = Some(PathBuf::from("/home/user/.alphacode/scratch"));
        // Default: persistent home scratch, not system temp.
        assert_eq!(
            scratch_dir_candidate(None, false, Some(workspace), home.clone()),
            Some((PathBuf::from("/home/user/.alphacode/scratch"), false))
        );
        // Opt-in: pinned under workspace tmp/, managed.
        assert_eq!(
            scratch_dir_candidate(None, true, Some(workspace), home.clone()),
            Some((PathBuf::from("/work/project/tmp/.alphacode-scratch"), true))
        );
        // Opt-in without a workspace falls back to home scratch.
        assert_eq!(
            scratch_dir_candidate(None, true, None, home.clone()),
            Some((PathBuf::from("/home/user/.alphacode/scratch"), false))
        );
        // Explicit env wins; a relative value pins to the workspace.
        assert_eq!(
            scratch_dir_candidate(
                Some(PathBuf::from("tmp/scratch")),
                true,
                Some(workspace),
                home.clone()
            ),
            Some((PathBuf::from("/work/project/tmp/scratch"), false))
        );
        assert_eq!(
            scratch_dir_candidate(
                Some(PathBuf::from("/data/scratch")),
                true,
                Some(workspace),
                home
            ),
            Some((PathBuf::from("/data/scratch"), false))
        );
    }

    #[test]
    fn prune_only_removes_old_entries_inside_marked_scratch() {
        let dir = std::env::temp_dir().join(format!(
            "alphacode-scratch-prune-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = std::time::SystemTime::now();
        let old = now - Duration::from_secs(20 * 24 * 60 * 60);
        std::fs::write(dir.join("old.txt"), "old").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(dir.join("old.txt"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        std::fs::write(dir.join("fresh.txt"), "fresh").unwrap();

        // Unmarked: nothing is a deletion candidate, however old.
        assert_eq!(prune_managed_scratch(&dir, now, SCRATCH_MAX_AGE), 0);
        assert!(dir.join("old.txt").exists());

        std::fs::write(dir.join(SCRATCH_MANAGED_MARKER), "managed").unwrap();
        std::fs::write(dir.join(".gitignore"), "*\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("fresh.txt"), dir.join("link.txt")).unwrap();
        assert_eq!(prune_managed_scratch(&dir, now, SCRATCH_MAX_AGE), 1);
        assert!(!dir.join("old.txt").exists());
        assert!(dir.join("fresh.txt").exists());
        assert!(dir.join(SCRATCH_MANAGED_MARKER).exists());
        assert!(dir.join(".gitignore").exists());
        #[cfg(unix)]
        assert!(dir.join("link.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Export the disk-backed scratch dir to tool shells on every platform.
///
/// On Windows (Git Bash path) POSIX scripts still read `$TMPDIR` / expect
/// `$ALPHACODE_SCRATCH_DIR`, and without this they silently wrote large
/// temp artifacts to `C:\Users\<u>\AppData\Local\Temp` instead. Windows-native
/// `TEMP`/`TMP` are intentionally left untouched so cmd.exe fallback and
/// installers keep their expected semantics.
fn configure_tool_scratch_in(command: &mut TokioCommand, working_dir: Option<&Path>) {
    if let Some(dir) = tool_scratch_dir_for(working_dir) {
        command
            .env("TMPDIR", &dir)
            .env("ALPHACODE_SCRATCH_DIR", dir);
    }
}

#[cfg(unix)]
fn configure_shell_process_group(command: &mut TokioCommand) {
    // Shells routinely spawn compilers, test runners, and dev servers. Put
    // the shell in its own process group so cancellation can signal the whole
    // tree (`kill(-pid)`), not just the direct shell.
    unsafe {
        command.pre_exec(|| {
            if libc::setpgid(0, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(not(unix))]
fn configure_shell_process_group(_command: &mut TokioCommand) {}

fn kill_shell_process_tree(pid: u32) {
    #[cfg(unix)]
    {
        let _ = crate::platform::signal_detached_process_group(pid, libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        let _ = crate::platform::signal_detached_process_group(pid, 0);
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
    }
}

/// Owns a shell child and force-kills its whole process tree if the owning
/// future is dropped before the command is disarmed.
///
/// `tokio::process::Child::kill_on_drop` terminates only the direct shell on
/// Windows (and only the shell process unless it leads its own process group
/// on Unix). Shells routinely spawn compilers, test runners, and dev servers as
/// children; leaving those alive leaks work after a cancelled or shut-down
/// task, and inherited stdout/stderr pipes can keep the task's readers open
/// indefinitely.
struct ShellChild {
    child: tokio::process::Child,
    process_tree_pid: Option<u32>,
}

impl ShellChild {
    fn new(child: tokio::process::Child) -> Self {
        let process_tree_pid = child.id();
        Self {
            child,
            process_tree_pid,
        }
    }

    fn disarm_process_tree_kill(&mut self) {
        self.process_tree_pid = None;
    }

    fn kill_process_tree_if_running(&mut self) {
        // A root PID from a process that already exited can be recycled;
        // never run `taskkill /T`/`kill(-pid)` against a stale PID. The direct
        // Tokio handle (`kill_on_drop`) remains the safe fallback for the
        // process we actually own.
        if !matches!(self.child.try_wait(), Ok(None)) {
            return;
        }
        if let Some(pid) = self.process_tree_pid {
            kill_shell_process_tree(pid);
        }
    }
}

impl std::ops::Deref for ShellChild {
    type Target = tokio::process::Child;

    fn deref(&self) -> &Self::Target {
        &self.child
    }
}

impl std::ops::DerefMut for ShellChild {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.child
    }
}

impl Drop for ShellChild {
    fn drop(&mut self) {
        if self.process_tree_pid.is_some() {
            self.kill_process_tree_if_running();
            self.process_tree_pid = None;
        }
    }
}

/// Cached path to Git Bash on Windows, resolved once at startup.
/// `None` when Git Bash is not installed; falls back to `cmd.exe`.
#[cfg(windows)]
static GIT_BASH_PATH: LazyLock<Option<String>> = LazyLock::new(|| {
    crate::alphacode_base::platform::git_bash_path().map(|path| path.to_string_lossy().into_owned())
});

fn scan_shell_url_issues(command: &str) -> crate::alphacode_command_risk::ShellUrlSafety {
    #[cfg(windows)]
    if GIT_BASH_PATH.is_none() {
        return crate::alphacode_command_risk::scan_for_shell_url_issues_with_cmd_fallback(command);
    }
    crate::alphacode_command_risk::scan_for_shell_url_issues(command)
}

#[cfg(windows)]
fn configure_shell_process(command: &mut TokioCommand) {
    crate::alphacode_base::platform::hide_helper_console(command.as_std_mut());
    // Captured Python output must not inherit the Windows ANSI code page.
    // Apply to both Git Bash and cmd.exe, including background commands.
    //
    // MSYS path conversion is disabled by default. Git Bash's MSYS runtime
    // rewrites arguments that look like POSIX paths before handing them to
    // native Windows programs: `/e/8718475559313` became `E:/8718…` and a
    // query string `/?q=stoel` became `C:/Program Files/Git/?q=…`, so HTTP
    // probes silently hit the wrong URL and returned bogus 400s until the
    // session happened to set these variables by hand. The variables are
    // honoured by both the MSYS and MSYS2 runtimes; cmd.exe ignores them.
    // Native programs that need Windows paths get them written as
    // `C:/…` (which conversion never touched anyway), and POSIX tools
    // keep the `/c/…` spelling they understand.
    command
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .env("MSYS_NO_PATHCONV", "1")
        .env("MSYS2_ARG_CONV_EXCL", "*");
}

#[cfg(test)]
fn build_shell_command(cmd_str: &str) -> TokioCommand {
    build_shell_command_in(cmd_str, None)
}

fn build_shell_command_in(cmd_str: &str, working_dir: Option<&Path>) -> TokioCommand {
    #[cfg(windows)]
    {
        // Prefer Git Bash when available so POSIX commands (ls, grep, cat, etc.)
        // work as documented. Only fall back to cmd.exe when Git Bash is not
        // installed, in which case the model receives cmd.exe-compatible output
        // and should use Windows-native commands.
        if let Some(ref bash_path) = *GIT_BASH_PATH {
            let mut cmd = TokioCommand::new(bash_path);
            cmd.arg("-c").arg(with_pipefail(cmd_str));
            configure_tool_scratch_in(&mut cmd, working_dir);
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
        configure_tool_scratch_in(&mut cmd, working_dir);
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
    let command = bounded_read_pipeline(cmd_str).unwrap_or_else(|| cmd_str.to_string());
    format!("set -o pipefail 2>/dev/null; {command}")
}

/// A successful bounded reader deliberately closes its pipe early. Accept
/// SIGPIPE only for that producer; preserve all other statuses and head errors.
/// For curl, drain the unread bytes instead: its status 23 also covers real
/// output-file failures and must never be broadly converted to success.
/// Compound commands, substitutions and arbitrary pipeline stages stay intact.
fn bounded_read_pipeline(command: &str) -> Option<String> {
    if command.contains(['\n', '`']) || command.contains("$(") || command.contains("<<") {
        return None;
    }
    let tokens = crate::alphacode_command_risk::tokenize(command);
    if tokens
        .iter()
        .filter(|token| token.is_operator && token.text == "|")
        .count()
        != 1
        || tokens
            .iter()
            .any(|token| token.is_operator && token.text != "|")
    {
        return None;
    }
    let segments = crate::alphacode_command_risk::split_segments(command);
    let [producer, reader] = segments.as_slice() else {
        return None;
    };
    if !matches!(
        producer.first()?.basename().as_str(),
        "grep" | "rg" | "find" | "cat" | "ls" | "curl" | "curl.exe"
    ) || reader.first()?.basename() != "head"
    {
        return None;
    }
    let arguments: Vec<&str> = reader
        .iter()
        .skip(1)
        .map(|token| token.text.as_str())
        .collect();
    let count = |value: &str| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit());
    let bounded = match arguments.as_slice() {
        [] => true,
        [flag, number] if matches!(*flag, "-n" | "-c") => count(number),
        [argument] => argument
            .strip_prefix("--lines=")
            .or_else(|| argument.strip_prefix("--bytes="))
            .or_else(|| argument.strip_prefix("-n"))
            .or_else(|| argument.strip_prefix("-c"))
            .or_else(|| argument.strip_prefix('-'))
            .is_some_and(count),
        _ => false,
    };
    if !bounded {
        return None;
    }
    let (producer, reader) = command.rsplit_once('|')?;
    if matches!(segments[0][0].basename().as_str(), "curl" | "curl.exe") {
        // curl uses status 23 for both a closed pipe and genuine file-write
        // failures. Drain after head instead of suppressing an ambiguous status.
        // The request is executed once, with its original arguments.
        return Some(format!(
            "{} | ( {}; __alphacode_reader_status=$?; cat >/dev/null; exit \"$__alphacode_reader_status\" )",
            producer.trim(),
            reader.trim()
        ));
    }
    Some(format!(
        "( {}; __alphacode_pipe_status=$?; if [ \"$__alphacode_pipe_status\" -eq 141 ]; then exit 0; fi; exit \"$__alphacode_pipe_status\" ) | {}",
        producer.trim(),
        reader.trim()
    ))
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
    // 141 is SIGPIPE: a downstream reader such as `head` closed after it had
    // enough output. Both are common, answer-bearing shell outcomes. Every
    // other non-zero status keeps its failure meaning.
    if code == 141 {
        return !output.output.trim().is_empty() && !contains_failure_marker(&output.output);
    }
    if code != 1 {
        return false;
    }
    let text = &output.output;
    !contains_failure_marker(text)
}

/// Substrings that mean "this exit 1 is a real error, not a no-match".
///
/// Kept deliberately small and specific: an empty or answer-only output with
/// status 1 or 141 is informational, but any of these phrases means the command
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

/// Marker written into a detached output file once the retained-output cap
/// is reached. Everything the command writes after this point is drained
/// and discarded so the command itself still runs to completion.
#[cfg(unix)]
const DETACHED_OUTPUT_TRUNCATION_MARKER: &str =
    "\n[alphacode: detached output truncated at 8 MiB; further output discarded]\n";
/// Bytes of the detached-output budget reserved for the truncation marker,
/// the write-failure note, and the final exit-code marker, so the finished
/// file stays within [`MAX_BACKGROUND_LOG_BYTES`] in total.
#[cfg(unix)]
const DETACHED_OUTPUT_MARKER_RESERVE_BYTES: u64 = 512;

#[cfg(unix)]
/// Create a detached command's output file owner-only (0600), the same
/// treatment the background manager gives its own output files. The file
/// holds arbitrary command output; until now this path created it with the
/// umask default (typically 0644) and was only mitigated by the task
/// directory being 0700.
///
/// `create_new` is deliberate: task ids are meant to be unique, and if one
/// ever collides with an existing task's file, failing (so the caller can
/// reserve a fresh id) is correct — appending would interleave two
/// commands' output and let one task's exit marker finalize the other.
fn open_detached_output(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
}

#[cfg(unix)]
fn build_detached_shell_wrapper_in(command: &str, working_dir: Option<&Path>) -> StdCommand {
    build_detached_shell_wrapper_with_cap(
        command,
        working_dir,
        MAX_BACKGROUND_LOG_BYTES - DETACHED_OUTPUT_MARKER_RESERVE_BYTES,
    )
}

/// Build the reload-persist wrapper shell.
///
/// The command's stdout/stderr used to be redirected straight into the
/// output file with no reader in between, so a chatty detached command
/// could grow the file without bound — on the runtime tmpfs that meant
/// filling RAM, and after a reload there is no parent process left to
/// notice. The cap therefore has to live inside the wrapper itself, which
/// is the only process guaranteed to outlive the server alongside the
/// command: output is piped through a limiter that retains the first
/// `content_cap` bytes, writes a truncation marker, then drains and
/// discards the rest so the command never dies of SIGPIPE and still runs
/// to completion. This matches the piped foreground path, which caps
/// retained output at the same 8 MiB budget.
///
/// Exit-status handling is explicit because the pipeline's own status is
/// the limiter's, not the command's:
/// - `PIPESTATUS[0]` is the command's real status and is what the exit
///   marker records and the wrapper exits with.
/// - If the limiter failed to write (ENOSPC on the output filesystem)
///   while the command itself succeeded, the result is reported as a
///   failure (exit 1 with a note) instead of a clean completion whose
///   output silently vanished. If the note/marker cannot be written
///   either, the missing exit marker already finalizes the task as
///   failed after a reload.
/// - `set +e` guards against a login profile enabling errexit, which
///   would otherwise kill the wrapper before the marker on any non-zero
///   command.
///
/// One behaviour change versus direct-to-file redirection: the wrapper
/// now waits for pipe EOF, so a command that daemonizes a child holding
/// stdout open keeps the task "running" until that child closes it. The
/// piped foreground path has always behaved this way; the idle hand-off
/// still backgrounds such a command instead of blocking the session.
#[cfg(unix)]
fn build_detached_shell_wrapper_with_cap(
    command: &str,
    working_dir: Option<&Path>,
    content_cap: u64,
) -> StdCommand {
    let mut cmd = StdCommand::new("bash");
    cmd.arg("-lc")
        .arg(format!(
            r#"set +e; eval "$ALPHACODE_RELOAD_DETACH_COMMAND" 2>&1 | {{ head -c {content_cap}; head_status=$?; extra=$(head -c 1 | wc -c); if [ "$extra" -gt 0 ]; then printf '{marker}' || head_status=1; cat >/dev/null; fi; [ "$head_status" -eq 0 ]; }}; pipe_statuses=("${{PIPESTATUS[@]}}"); status=${{pipe_statuses[0]}}; if [ "$status" -eq 0 ] && [ "${{pipe_statuses[1]}}" -ne 0 ]; then printf '\n[alphacode: detached output could not be written (disk full?); reporting failure]\n'; status=1; fi; printf '\n--- Command finished with exit code: %s ---\n' "$status"; exit "$status""#,
            marker = DETACHED_OUTPUT_TRUNCATION_MARKER,
        ))
        .env("ALPHACODE_RELOAD_DETACH_COMMAND", command);
    if let Some(dir) = tool_scratch_dir_for(working_dir) {
        cmd.env("TMPDIR", &dir).env("ALPHACODE_SCRATCH_DIR", dir);
    }
    // This wrapper runs a model-supplied command string, so it gets the same
    // environment treatment as the normal bash tool path.
    crate::alphacode_core::env::strip_internal_env(&mut cmd);
    cmd
}

fn format_command_output(mut output: String, exit_code: Option<i32>) -> String {
    let unsupported_curl_metric = output
        .to_ascii_lowercase()
        .contains("unknown --write-out variable");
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
        // Exit 1/141 with an answer-only output is informational. Say so with a
        // marker the TUI does not paint as an error, so a correct `grep` miss,
        // false `test`, or bounded early-closing pipeline is not shown as failed.
        // The transcript-render heuristic keys on `Exit code:`; `Note:` does not
        // match it; the hints below explain each informational status.
        let informational = (code == 1 || code == 141 && !output.trim().is_empty())
            && !contains_failure_marker(&output);
        if informational {
            output.push_str(&format!(
                "\n\nNote: exit status {code} (informational, not an error)"
            ));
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
        if code == 23 && lower.contains("curl:") {
            output.push_str("\nHint: curl could not write its output. Check output/header paths, permissions and free space. An early-closing pipeline reader can also cause this: save the response to a writable file before inspecting a bounded preview, or use a reader that drains stdin. Preserve the failure status; do not hide it with `|| true`. Do not repeat a state-changing request just to recover its output.");
        } else if code == 2
            && (lower.contains("syntax error near unexpected token")
                || lower.contains("syntax error: unexpected"))
        {
            output.push_str("\nHint: Bash rejected the command before it ran. Check that quotes and parentheses are balanced, and keep a URL containing shell characters inside one quoted argument, for example `curl -sS 'https://example.test/api/(v1)?q=1' | head -n 30`. If that command is already balanced, split it into a simple curl request and a separate output-inspection command; do not repeat a state-changing request until you know whether it ran.");
        } else if lower.contains("unexpected eof") || lower.contains("unterminated quoted string") {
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

    if unsupported_curl_metric {
        output.push_str("\nHint: This curl build does not support a requested --write-out variable. Check `curl --version` and its installed help/manual, then use supported fields such as %{http_code}. The requested metric is unavailable; an empty value is not evidence of a successful check.");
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
#[path = "bash/utf8_truncation_tests.rs"]
mod utf8_truncation_tests;

/// Read-only classification for a shell command (N-8).
///
/// A command is read-only when *every* segment it runs is a simple command
/// whose program is on the read-only allowlist (with per-program flag guards
/// for the few that can write through an argument). Segments are the pieces
/// split by `|`, `||`, `&&`, `;` and a lone `&`: chaining read-only commands
/// cannot mutate anything, so `grep -rn foo src | head -20` qualifies.
///
/// This originally accepted only a *single* bare command, which made every
/// realistic diagnostic — a pipe, a `&&`, a `2>/dev/null` — `Mutating`. Two
/// measured consequences: read-only inspection calls in one assistant message
/// were serialized even though the scheduler is designed to run a read-only
/// run concurrently (see `agent::parallel_tools`), and the agent's own
/// "batch independent checks" guidance produced no parallelism at all. A batch
/// of ten `grep … | head` calls therefore cost ten round-trips of wall time
/// instead of one.
///
/// Safety is preserved by construction rather than by narrowing the
/// grammar: a `ReadOnly` verdict requires every executed program to be
/// allowlisted, so a chain can only compose commands that individually
/// cannot write. Command substitution (`$`, backticks — active even inside
/// double quotes), subshells (`(`, `)`), and redirections to anything other
/// than `/dev/null` (or an fd duplication) stay disqualified. Anything
/// unrecognized, unbalanced, or merely ambiguous returns `false` and keeps
/// the historical serialized behavior, so misclassification costs
/// parallelism, never safety.
pub(crate) fn command_is_read_only(command: &str) -> bool {
    let Some(segments) = split_read_only_segments(command) else {
        return false;
    };
    if segments.is_empty() {
        return false;
    }
    segments.iter().all(|segment| segment_is_read_only(segment))
}

/// Programs that only read. Each entry must be incapable of writing or of
/// executing another program when invoked with arbitrary arguments, or be
/// paired with a flag guard in [`segment_is_read_only`].
///
/// Deliberately absent, with the reason each was rejected: `env` and `xargs`
/// execute their arguments (`env FOO=1 rm -rf x`); `hostname <name>` and
/// `date MMDDhhmm` change machine state positionally; `xxd -r in out` and
/// `tree -o file` write through a positional argument. A program that can be
/// made to write by *some* argument is not read-only, however convenient the
/// common invocation looks.
const READ_ONLY_PROGRAMS: &[&str] = &[
    "ls",
    "cat",
    "head",
    "tail",
    "wc",
    "grep",
    "rg",
    "pwd",
    "which",
    "stat",
    "file",
    "du",
    "df",
    "ps",
    "printenv",
    "uname",
    "id",
    "whoami",
    "tree",
    "find",
    "echo",
    "printf",
    "dirname",
    "basename",
    "realpath",
    "readlink",
    "nl",
    "tac",
    "rev",
    "cut",
    "tr",
    "sort",
    "diff",
    "cmp",
    "seq",
    "expr",
    "nproc",
    "jq",
    "strings",
    "od",
    "hexdump",
    "sha256sum",
    "sha1sum",
    "md5sum",
    "shasum",
];

/// `git` subcommands that only read. Mutating subcommands share the same
/// binary (`branch -D`, `tag -d`, `remote add`, `config <key> <value>`,
/// `stash drop`, `worktree add` all write), so the allowlist is by
/// subcommand and never by flag.
const READ_ONLY_GIT_SUBCOMMANDS: &[&str] = &[
    "status",
    "log",
    "diff",
    "show",
    "rev-parse",
    "ls-files",
    "ls-tree",
    "cat-file",
    "blame",
    "describe",
    "shortlog",
    "reflog",
    "grep",
    "whatchanged",
    "cherry",
    "name-rev",
    "merge-base",
    "count-objects",
];

/// True when `chars` holds the `/dev/null` sink at `start` as a complete word.
///
/// A prefix match alone is not enough: `ls >/dev/nullfoo` writes a real file
/// named `/dev/nullfoo`, yet the prefix check would treat it as the sink and
/// classify the command read-only.
fn starts_with_devnull(chars: &[char], start: usize) -> bool {
    const SINK: &[char] = &['/', 'd', 'e', 'v', '/', 'n', 'u', 'l', 'l'];
    if chars.len() < start + SINK.len() || chars[start..start + SINK.len()] != *SINK {
        return false;
    }
    match chars.get(start + SINK.len()) {
        None => true,
        // The word ends at whitespace, a command separator, or another
        // redirection. Anything else extends the path (`/dev/nullfoo`).
        Some(c) => matches!(c, ' ' | '\t' | '\r' | '\n' | ';' | '&' | '|' | '<' | '>'),
    }
}

/// Split a command into the simple commands it executes, or `None` when it
/// contains syntax this module refuses to reason about.
///
/// Quoting is tracked so a separator *inside* quotes is literal text: the
/// `|` in `grep "a|b" file` is not a pipeline. Double quotes do not suppress
/// substitution in any POSIX shell, so `$` and backticks remain disqualified
/// inside them; single quotes do suppress it.
fn split_read_only_segments(command: &str) -> Option<Vec<String>> {
    const DEVNULL_LEN: usize = 9;
    let chars: Vec<char> = command.chars().collect();
    let mut segments: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut index = 0;

    // A separator ends the current segment. An empty segment in the middle of
    // a command (`a && && b`) is malformed; a trailing separator (`a &`) is
    // fine and simply ends the command.
    fn end_segment(segments: &mut Vec<String>, current: &mut String) -> Option<()> {
        let trimmed = current.trim();
        if trimmed.is_empty() {
            return None;
        }
        segments.push(trimmed.to_string());
        current.clear();
        Some(())
    }

    // Strip a trailing file-descriptor number (`2` in `2>`) that belongs to
    // the redirection rather than to the preceding word.
    fn strip_fd_suffix(current: &mut String) {
        while current.ends_with(|c: char| c.is_ascii_digit()) {
            current.pop();
        }
    }

    while index < chars.len() {
        let c = chars[index];
        if in_single {
            if c == '\'' {
                in_single = false;
            }
            current.push(c);
            index += 1;
            continue;
        }
        if in_double {
            match c {
                '"' => {
                    in_double = false;
                    current.push(c);
                    index += 1;
                }
                '\\' => {
                    current.push(c);
                    if index + 1 < chars.len() {
                        current.push(chars[index + 1]);
                        index += 2;
                    } else {
                        index += 1;
                    }
                }
                // Substitution stays active inside double quotes.
                '$' | '`' => return None,
                _ => {
                    current.push(c);
                    index += 1;
                }
            }
            continue;
        }
        match c {
            '\'' => {
                in_single = true;
                current.push(c);
                index += 1;
            }
            '"' => {
                in_double = true;
                current.push(c);
                index += 1;
            }
            '\\' => {
                current.push(c);
                if index + 1 < chars.len() {
                    current.push(chars[index + 1]);
                    index += 2;
                } else {
                    index += 1;
                }
            }
            // Substitution and subshells can run arbitrary programs.
            '$' | '`' | '(' | ')' => return None,
            '|' => {
                index += usize::from(index + 1 < chars.len() && chars[index + 1] == '|') + 1;
                end_segment(&mut segments, &mut current)?;
            }
            ';' => {
                index += 1;
                end_segment(&mut segments, &mut current)?;
            }
            '&' => {
                // `&&` chains; a lone `&` backgrounds. Neither writes by
                // itself, so both continue to the next segment.
                index += usize::from(index + 1 < chars.len() && chars[index + 1] == '&') + 1;
                end_segment(&mut segments, &mut current)?;
            }
            '\n' | '\r' => {
                index += 1;
                end_segment(&mut segments, &mut current)?;
            }
            '>' => {
                strip_fd_suffix(&mut current);
                index += 1;
                // `>>` appends like `>` writes, so consume it identically.
                if index < chars.len() && chars[index] == '>' {
                    index += 1;
                }
                while index < chars.len() && chars[index] == ' ' {
                    index += 1;
                }
                // `>&2` / `>&1`: duplicating an fd writes no file.
                if index < chars.len() && chars[index] == '&' {
                    index += 1;
                    if index < chars.len() && (chars[index] == '1' || chars[index] == '2') {
                        index += 1;
                        continue;
                    }
                    return None;
                }
                if starts_with_devnull(&chars, index) {
                    index += DEVNULL_LEN;
                    continue;
                }
                return None;
            }
            '<' => {
                strip_fd_suffix(&mut current);
                index += 1;
                while index < chars.len() && chars[index] == ' ' {
                    index += 1;
                }
                if starts_with_devnull(&chars, index) {
                    index += DEVNULL_LEN;
                    continue;
                }
                return None;
            }
            _ => {
                current.push(c);
                index += 1;
            }
        }
    }
    // An unterminated quote means the command was not understood; refuse to
    // classify it rather than guess where a separator would have been.
    if in_single || in_double {
        return None;
    }
    if !current.trim().is_empty() {
        segments.push(current.trim().to_string());
    }
    Some(segments)
}

/// Whether one simple command is on the read-only allowlist.
fn segment_is_read_only(segment: &str) -> bool {
    let words = shell_words(segment);
    let Some(program_word) = words.first() else {
        return false;
    };
    let program = program_word.rsplit('/').next().unwrap_or(program_word);
    if program == "git" {
        // `git` needs a read-only *subcommand*; flags alone do not decide it.
        // Locate it by position so global options that precede it can also be
        // inspected (`git -p log` forces a pager).
        let Some(offset) = words.iter().skip(1).position(|word| !word.starts_with('-')) else {
            return false;
        };
        let subcommand_index = offset + 1;
        let subcommand = words[subcommand_index].as_str();
        // A read-only subcommand can still write or execute through these
        // arguments: `--output=<file>` writes, `-O` (or a short bundle
        // containing it) opens files in a program, `--exec-path` selects a
        // different git implementation, and `--config-env`/`--filters`/
        // `--textconv`/`--ext-diff` can run configured commands. Refusing
        // them costs a false negative, never safety.
        if words.iter().skip(1).any(|word| {
            word == "--output"
                || word.starts_with("--output=")
                || word == "--open-files-in-pager"
                || word.starts_with("--open-files-in-pager=")
                || word == "--exec-path"
                || word.starts_with("--exec-path=")
                || word == "--config-env"
                || word.starts_with("--config-env=")
                || word == "--ext-diff"
                || word == "--textconv"
                || word == "--filters"
                || (word.starts_with('-') && !word.starts_with("--") && word.contains('O'))
        }) {
            return false;
        }
        // `-p` before the subcommand means "paginate" and runs `core.pager`;
        // after the subcommand it is the patch flag on `git log`, which reads.
        if words[1..subcommand_index]
            .iter()
            .any(|word| word == "-p" || word == "--paginate")
        {
            return false;
        }
        if subcommand == "reflog"
            && words
                .iter()
                .any(|word| word == "delete" || word == "expire")
        {
            return false;
        }
        return READ_ONLY_GIT_SUBCOMMANDS.contains(&subcommand);
    }
    if !READ_ONLY_PROGRAMS.contains(&program) {
        return false;
    }
    // Per-program guards for allowlisted tools that can write or execute
    // through an argument. Anything matched here stays `Mutating`.
    match program {
        "find" => !words.iter().skip(1).any(|word| {
            matches!(
                word.as_str(),
                "-delete"
                    | "-exec"
                    | "-execdir"
                    | "-ok"
                    | "-okdir"
                    | "-fprint"
                    | "-fprintf"
                    | "-fls"
                    | "-fprint0"
            )
        }),
        // `-o FILE` writes the sorted output. getopt also accepts the value
        // attached (`-oFILE`) and bundled with other flags (`-uoFILE`), so any
        // short-option word containing `o` is refused. `-T` writes temporary
        // files and `--compress-program` executes the named program.
        "sort" => !words.iter().skip(1).any(|word| {
            word == "--output"
                || word.starts_with("--output=")
                || word == "--compress-program"
                || word.starts_with("--compress-program=")
                || word == "--temporary-directory"
                || word.starts_with("--temporary-directory=")
                || (word.starts_with('-')
                    && !word.starts_with("--")
                    && (word.contains('o') || word.contains('T')))
        }),
        // `-o FILE` writes the tree; refuse the attached and bundled forms too.
        "tree" => !words
            .iter()
            .skip(1)
            .any(|word| word.starts_with('-') && !word.starts_with("--") && word.contains('o')),
        // `file -C` compiles the magic database, writing `<magic>.mgc`.
        "file" => !words.iter().skip(1).any(|word| {
            word == "--compile"
                || word.starts_with("--compile=")
                || (word.starts_with('-') && !word.starts_with("--") && word.contains('C'))
        }),
        // `rg --pre` and `rg --pager` execute their argument.
        "rg" => !words.iter().skip(1).any(|word| {
            word == "--pre"
                || word.starts_with("--pre=")
                || word == "--pager"
                || word.starts_with("--pager=")
        }),
        _ => true,
    }
}

/// Split a segment into shell words, resolving quotes and backslash escapes.
///
/// `split_whitespace` is not sufficient here: `'ls'` and `"/bin/ls"` must
/// resolve to `ls`, and a quoted argument must not be mistaken for the
/// program name. Substitution is already rejected during segmentation, so
/// this only has to resolve literal quoting.
fn shell_words(segment: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut has_word = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = segment.chars().peekable();
    while let Some(c) = chars.next() {
        if in_single {
            if c == '\'' {
                in_single = false;
            } else {
                current.push(c);
            }
            continue;
        }
        if in_double {
            match c {
                '"' => in_double = false,
                '\\' => {
                    if let Some(next) = chars.next() {
                        current.push(next);
                    }
                }
                _ => current.push(c),
            }
            continue;
        }
        match c {
            '\'' => {
                in_single = true;
                has_word = true;
            }
            '"' => {
                in_double = true;
                has_word = true;
            }
            '\\' => {
                if let Some(next) = chars.next() {
                    current.push(next);
                    has_word = true;
                }
            }
            c if c.is_whitespace() => {
                if has_word {
                    words.push(std::mem::take(&mut current));
                    has_word = false;
                }
            }
            _ => {
                current.push(c);
                has_word = true;
            }
        }
    }
    if has_word {
        words.push(current);
    }
    words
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
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    run_in_background: Option<bool>,
    /// Foreground only: opt out of automatic backgrounding when the command is
    /// silent past the idle window. `None` (the default) allows the hand-off;
    /// `false` keeps the command in the foreground until it finishes or its
    /// timeout is reached.
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    auto_background: Option<bool>,
    #[serde(default = "default_true", deserialize_with = "default_true_if_null")]
    notify: bool,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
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
#[path = "bash/input_contract_tests.rs"]
mod input_contract_tests;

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

#[path = "bash/timeout_wrapper.rs"]
mod timeout_wrapper;
#[cfg(windows)]
use timeout_wrapper::convert_posix_drive_paths;
use timeout_wrapper::strip_timeout_wrapper;
#[path = "bash_destructive_gate.rs"]
mod destructive_gate;
use destructive_gate::destructive_command_refusal;

/// Whether the H1-H6 hunt hardening rules arm for this session: an
/// installed scope policy, or an active engagement/hunt context even
/// without a scope grant. Ordinary coding sessions (neither) are
/// completely unaffected; ledger-only (CTF) sessions are excluded by
/// `engagement_active`.
fn hunt_hardening_armed(session_id: &str) -> bool {
    hardening_armed(
        super::scope::session_scope_policy(session_id).is_some(),
        crate::engagement_runtime::engagement_active(session_id),
    )
}

/// Pure arming predicate, split out for unit testing.
fn hardening_armed(scope_installed: bool, engagement_active: bool) -> bool {
    scope_installed || engagement_active
}

#[cfg(test)]
mod hunt_arming_tests {
    use super::hardening_armed;

    #[test]
    fn hardening_arms_on_scope_or_engagement_not_neither() {
        assert!(hardening_armed(true, false), "scoped hunt");
        assert!(
            hardening_armed(false, true),
            "no-grant hunt: engagement context alone must arm hardening"
        );
        assert!(hardening_armed(true, true));
        assert!(
            !hardening_armed(false, false),
            "ordinary coding session stays unhardened"
        );
    }
}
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

    fn execution_class(&self, input: &Value) -> ToolExecutionClass {
        // Simple read-only commands (an `ls`, a `grep`, a plain `find`)
        // may run in parallel with other read-only calls; everything else
        // keeps the serialized default. See `command_is_read_only`.
        match input.get("command").and_then(Value::as_str) {
            Some(command) if command_is_read_only(command) => ToolExecutionClass::ReadOnly,
            _ => ToolExecutionClass::Mutating,
        }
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
        let mut params: BashInput = match super::serde_coerce::from_value_ref(&input) {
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
            // Native Windows Python does not understand Git Bash drive
            // prefixes (`/c/Users/...`); rewrite them to `C:/...`
            // before the command runs.
            params.command = convert_posix_drive_paths(&params.command);
        }

        // A leading GNU `timeout` wrapper kills the child on expiry
        // and discards its partial output (exit 124). Convert it to
        // the tool's own timeout, which promotes the command to the
        // background and preserves the output instead. An explicit
        // `timeout` parameter wins over the wrapper's duration.
        if params.timeout.is_none()
            && let Some((timeout_ms, inner)) = strip_timeout_wrapper(&params.command)
        {
            params.timeout = Some(timeout_ms);
            params.command = inner;
        }

        // Destructive-command gate: refuse only commands that would destroy a
        // protected path (home directory, credential store, or system root).
        // Routine authorized security tooling (nmap, subfinder, nuclei, httpx,
        // ffuf, curl against in-scope targets, etc.) is allowed through.
        // Hunt mode additionally arms the H1-H6 hardening rules against
        // target-supplied artifacts. Hunt mode is an installed session
        // scope policy OR an active engagement/hunt context: arming on
        // the scope grant alone left no-grant hunts — which read the
        // same attacker-controlled target content — with no hardening
        // at all.
        if let Some(refusal) = destructive_command_refusal(
            &params.command,
            params.justification.as_deref(),
            ctx.working_dir.clone(),
            hunt_hardening_armed(&ctx.session_id),
        ) {
            return Err(anyhow::anyhow!(refusal));
        }

        // Refuse an unquoted URL query before invoking any shell. A post-run
        // warning was too late: cmd.exe or bash had already split the URL at
        // `&`/`|` and possibly executed the tail as a second command.
        if let crate::alphacode_command_risk::ShellUrlSafety::Warning(warning) =
            scan_shell_url_issues(&params.command)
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

        let mut command = build_shell_command_in(&params.command, ctx.working_dir.as_deref());
        configure_shell_process_group(&mut command);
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
        let mut child = ShellChild::new(command.spawn()?);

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
                                        tool_call_id: tool_call_id.clone(),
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
                // Both child and its inherited pipes are finished; disarm only
                // now so a cancellation during the reader drain still kills
                // descendants that kept the pipes open.
                child.disarm_process_tree_kill();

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
            let heartbeat_limit = Duration::from_millis(
                std::env::var("ALPHACODE_COMMAND_HEARTBEAT_MS")
                    .ok()
                    .and_then(|value| value.parse().ok())
                    .filter(|value| *value > 0)
                    .unwrap_or(60_000),
            );
            loop {
                let now = Instant::now();
                let remaining = deadline.saturating_duration_since(now);
                let slice = remaining.min(poll).min(heartbeat_limit);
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
                        if let Some(heartbeat_idle) = activity.heartbeat_idle() {
                            if heartbeat_idle >= heartbeat_limit
                                && !awaiting_input.load(Ordering::Relaxed)
                            {
                                work_handle.abort();
                                return Err(anyhow::anyhow!(
                                    "Command failed: no ALPHACODE_PROGRESS or ALPHACODE_CHECKPOINT heartbeat within {}ms",
                                    heartbeat_limit.as_millis()
                                ));
                            }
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
        let display_name = summarize_background_command(params.intent.as_deref(), &params.command);

        // Reserve the output file with create_new semantics: if the
        // reserved task id ever collides with an existing task's file,
        // take a fresh id instead of appending to (or overwriting) that
        // task's output. Bounded so a genuinely broken task directory
        // surfaces its real error instead of looping.
        let mut info = manager.reserve_task_info();
        let stdout = {
            let mut attempts = 0;
            loop {
                match open_detached_output(&info.output_file) {
                    Ok(file) => break file,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::AlreadyExists && attempts < 8 =>
                    {
                        attempts += 1;
                        info = manager.reserve_task_info();
                    }
                    Err(error) => return Err(error.into()),
                }
            }
        };

        let mut cmd = build_detached_shell_wrapper_in(&params.command, ctx.working_dir.as_deref());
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
        // Background-task hygiene (AlphaBench post-mortem P2): no
        // overlapping wake:true jobs against one host — the second
        // writer shares the target's rate limit with the first and
        // the 429s corrupt detectors into false HITs.
        crate::background::global()
            .check_wake_overlap("bash", &ctx.session_id, wake)
            .await
            .map_err(anyhow::Error::msg)?;
        let info = crate::background::global()
            .spawn_with_notify(
                "bash",
                Some(display_name.clone()),
                &ctx.session_id,
                notify,
                wake,
				move |output_path| async move {
					let mut cmd = build_shell_command_in(&command, working_dir.as_deref());
					configure_shell_process_group(&mut cmd);
					cmd.kill_on_drop(true)
						.stdout(Stdio::piped())
						.stderr(Stdio::piped());
                    if let Some(ref dir) = working_dir {
                        cmd.current_dir(dir);
                    }
                    let mut child = ShellChild::new(
                        cmd.spawn()
                            .map_err(|e| anyhow::anyhow!("Failed to spawn command: {}", e))?,
                    );

                    // Stream output to file
                    let mut file = tokio::fs::File::create(&output_path)
                        .await
                        .map_err(|e| anyhow::anyhow!("Failed to create output file: {}", e))?;
                    let mut retained_bytes = 0u64;

                    // Read stdout and stderr truly concurrently using select!
                    // Sequential reads can deadlock if the unread pipe fills up.
                    let stdout = child.stdout.take();
                    let stderr = child.stderr.take();

                    let mut stdout_reader = stdout.map(BufReader::new);
                    let mut stderr_reader = stderr.map(BufReader::new);
                    let mut stdout_done = stdout_reader.is_none();
                    let mut stderr_done = stderr_reader.is_none();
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
	                                // `child` is the *shell* (Git Bash, or
	                                // cmd.exe on the fallback path), not the
	                                // command the model actually launched.
	                                // `start_kill` terminates only that one
	                                // process, so the compilers, test runners
	                                // and dev servers it spawned would be
	                                // reparented and keep running while still
	                                // holding the output pipes open.
	                                child.kill_process_tree_if_running();
	                                // Reap the leader directly in case the
	                                // tree kill was unavailable or failed.
	                                let _ = child.start_kill();
	                                break;
	                            }
                            line = async {
                                match stdout_reader.as_mut() {
                                    Some(r) => next_background_line(r).await,
                                    None => std::future::pending().await,
                                }
                            }, if !stdout_done => {
                                match line {
                                    Ok(Some(line)) => {
                                        handle_background_output_line(&output_path, &mut file, &mut retained_bytes, &line, false).await;
                                    }
                                    _ => { stdout_done = true; stdout_reader = None; }
                                }
                            }
                            line = async {
                                match stderr_reader.as_mut() {
                                    Some(r) => next_background_line(r).await,
                                    None => std::future::pending().await,
                                }
                            }, if !stderr_done => {
                                match line {
                                    Ok(Some(line)) => {
                                        handle_background_output_line(&output_path, &mut file, &mut retained_bytes, &line, true).await;
                                    }
                                    _ => { stderr_done = true; stderr_reader = None; }
                                }
                            }
                        }
                    }

                    if timed_out {
                        let _ = child.wait().await;
                        child.disarm_process_tree_kill();
                        let msg = timeout_message(timeout_ms.unwrap_or_default());
                        let timeout_line = format!("\n--- {} ---\n", msg);
                        file.write_all(timeout_line.as_bytes()).await.ok();
                        return Ok(TaskResult::failed(Some(124), msg));
                    }

                    let status = child.wait().await?;
                    child.disarm_process_tree_kill();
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
#[path = "bash/detached_output_tests.rs"]
mod detached_output_tests;

#[cfg(test)]
#[path = "bash/informational_exit_tests.rs"]
mod informational_exit_tests;

#[cfg(test)]
#[path = "bash/read_only_classification_tests.rs"]
mod read_only_classification_tests;
