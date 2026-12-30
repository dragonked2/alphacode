//! Shared helpers for the external recon tools.
//!
//! Every `subfinder`/`httpx`/`katana`/`dnsx`/`ffuf`/`gau`/`waybackurls`
//! wrapper has the same three problems, and solving them once here is both
//! smaller and more reliable than fixing them seven times:
//!
//! 1. **Unbounded execution.** A bare `Command::output().await` has no
//!    deadline and no `kill_on_drop`, so a tool that wedges on a network stall
//!    pins the agent turn forever. [`run_bounded`] applies a hard timeout and
//!    kills the child on expiry.
//! 2. **Unbounded output.** `.output()` buffers all of stdout *and* stderr in
//!    memory before anything is parsed. `gau` against a large domain routinely
//!    produces 10^5-10^6 URLs, and ffuf against a large wordlist more.
//!    [`run_bounded`] now caps captured process output, while [`parse_lines`]
//!    applies the smaller user-facing result cap.
//! 3. **Wrong flag names silently fatal.** These are all `goflags` or stdlib
//!    `flag` programs: an unrecognised flag makes them print usage and exit 2.
//!    Crucially, goflags directs flag errors to **stdout**, not stderr, so
//!    reporting only stderr produces the useless message
//!    `katana exited with error: ` with nothing after it.
//!    [`describe_failure`] looks at both streams.
//!
//! Plus input validation ([`validate_hostname`], [`validate_target`]): a domain
//! beginning with `-` is parsed as a flag by every one of these tools, so
//! `{"domain": "-o"}` silently changes behaviour instead of erroring.

use std::time::Duration;

use anyhow::Result;
use std::path::Path;

/// Hard ceiling for worker counts accepted from model-generated tool input.
pub const MAX_RECON_WORKERS: usize = 500;
/// Maximum crawler depth accepted from model-generated tool input.
pub const MAX_RECON_DEPTH: usize = 20;
/// Maximum packet/request rate accepted from model-generated tool input.
pub const MAX_RECON_RATE: u64 = 100_000;
/// Maximum per-request timeout accepted by recon wrappers.
pub const MAX_RECON_TIMEOUT_SECS: u64 = 300;

/// Reject crawl depths large enough to trigger an effectively unbounded crawl.
pub fn validate_recon_depth(depth: usize, tool: &str) -> Result<usize> {
    anyhow::ensure!(
        depth <= MAX_RECON_DEPTH,
        "{tool} depth must not exceed {MAX_RECON_DEPTH}; received {depth}."
    );
    Ok(depth)
}

/// Resolve and validate a scanner packet/request rate.
pub fn positive_recon_rate(value: Option<u64>, default: u64, tool: &str) -> Result<u64> {
    let rate = value.unwrap_or(default);
    anyhow::ensure!(
        (1..=MAX_RECON_RATE).contains(&rate),
        "{tool} rate must be between 1 and {MAX_RECON_RATE}; received {rate}."
    );
    Ok(rate)
}

/// Resolve and validate a per-request timeout in seconds.
pub fn recon_timeout_secs(value: Option<u64>, default: u64, tool: &str) -> Result<u64> {
    let timeout = value.unwrap_or(default);
    anyhow::ensure!(
        (1..=MAX_RECON_TIMEOUT_SECS).contains(&timeout),
        "{tool} timeout must be between 1 and {MAX_RECON_TIMEOUT_SECS} seconds; received {timeout}."
    );
    Ok(timeout)
}

/// Resolve an optional worker count and reject values outside the range that
/// external scanners can use safely on a general-purpose desktop host.
pub fn positive_worker_count(value: Option<usize>, default: usize, tool: &str) -> Result<usize> {
    let workers = value.unwrap_or(default);
    anyhow::ensure!(
        (1..=MAX_RECON_WORKERS).contains(&workers),
        "{tool} worker count must be between 1 and {MAX_RECON_WORKERS}; received {workers}."
    );
    Ok(workers)
}

/// Default wall-clock budget for a single recon invocation.
///
/// Generous, because `subfinder -all` and `gau` legitimately talk to dozens of
/// passive sources, but finite — the point is that a *hang* must surface as an
/// error rather than never returning.
pub const DEFAULT_TOOL_TIMEOUT: Duration = Duration::from_secs(300);

/// Cap on retained output lines. Beyond this we truncate and say so, rather
/// than silently handing the model a truncated list it may treat as complete.
///
/// 20,000, not 5,000: retained lines are what engagement asset
/// discovery scans (2,000 assets per call), and duplicate-heavy dumps
/// spent the old 5,000-line budget before reaching distinct assets.
/// The byte cap below still bounds memory. Spilling the full output
/// to the hunt directory and naming the path needs a session-aware
/// variant of [`parse_lines`] plus caller wiring; until then the
/// truncation notice remains the honest bound.
pub const MAX_OUTPUT_LINES: usize = 20_000;

/// Cap on retained output bytes, applied in addition to [`MAX_OUTPUT_LINES`].
pub const MAX_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

/// Hard per-stream process capture limit. Parsing retains only a small fraction
/// of this, but allowing some headroom avoids rejecting ordinary large scans.
const MAX_CAPTURE_BYTES: usize = 64 * 1024 * 1024;

/// Add Alphacode identification to scanners that accept repeated `-H` request
/// headers. Preserve an explicitly supplied User-Agent.
pub fn append_default_user_agent_header(args: &mut Vec<String>, headers: &[String]) {
    let has_user_agent = headers.iter().any(|header| {
        header
            .split_once(':')
            .is_some_and(|(name, _)| name.trim().eq_ignore_ascii_case("user-agent"))
    });
    if !has_user_agent {
        args.push("-H".to_string());
        args.push(format!(
            "User-Agent: {}",
            crate::alphacode_provider_core::ALPHACODE_USER_AGENT
        ));
    }
}

/// Run an external tool with a hard deadline, killing the child on expiry.
///
/// Returns the captured output, or a human-readable error naming the tool and
/// the timeout. Never hangs, and never leaves an orphan process behind.
pub async fn run_bounded(
    program: &str,
    args: &[String],
    timeout: Duration,
) -> Result<std::process::Output, String> {
    run_bounded_in(program, args, None, timeout).await
}

/// Variant of [`run_bounded`] that runs the child from a chosen working
/// directory. The same timeout, cancellation, and per-stream output caps apply.
pub async fn run_bounded_in(
    program: &str,
    args: &[String],
    working_dir: Option<&Path>,
    timeout: Duration,
) -> Result<std::process::Output, String> {
    let child = spawn_recon_tool(program, args, working_dir, false).await?;
    wait_bounded(child, program, timeout).await
}

/// Variant of [`run_bounded`] for stdin-contract tools (anew, qsreplace,
/// gf, httprobe, kxss, unfurl, meg): the list input is piped to the
/// child's stdin instead of being passed positionally while stdin is
/// nulled — the combination that made those wrappers no-op or burn the
/// full timeout. Same deadline, caps, hidden console, and auto-setup
/// retry as [`run_bounded`]. Stdin is written from a spawned task so a
/// child that fills its stdout pipe before consuming stdin cannot
/// deadlock the writer.
pub async fn run_bounded_with_stdin(
    program: &str,
    args: &[String],
    stdin_bytes: Vec<u8>,
    timeout: Duration,
) -> Result<std::process::Output, String> {
    let mut child = spawn_recon_tool(program, args, None, true).await?;
    if let Some(mut stdin) = child.stdin.take() {
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt as _;
            // A child that exits early (bad flag, empty result) closes
            // the pipe; that surfaces through its exit status/stderr,
            // not as a writer error worth masking it with.
            let _ = stdin.write_all(&stdin_bytes).await;
            let _ = stdin.shutdown().await;
        });
    }
    wait_bounded(child, program, timeout).await
}

/// Hard cap on list input fed to a stdin-contract tool. Matches the
/// retained-output byte cap: larger lists belong in a file the tool
/// reads itself, not in a pipe this process buffers whole.
pub const MAX_STDIN_LIST_BYTES: usize = 16 * 1024 * 1024;

/// Resolve a wrapper `input` value to the list bytes a stdin-contract
/// tool consumes: an existing file is read (bounded), anything else is
/// treated as inline list content (one host/URL, or newline-separated
/// entries) exactly as the model supplied it.
pub fn read_list_input(input: &str) -> Result<Vec<u8>, String> {
    let path = Path::new(input.trim());
    if path.is_file() {
        let bytes = std::fs::read(path)
            .map_err(|error| format!("could not read input file {}: {error}", path.display()))?;
        if bytes.len() > MAX_STDIN_LIST_BYTES {
            return Err(format!(
                "input file {} is {} bytes, over the {} MiB stdin list cap; split the list and retry",
                path.display(),
                bytes.len(),
                MAX_STDIN_LIST_BYTES / (1024 * 1024)
            ));
        }
        return Ok(bytes);
    }
    let mut bytes = input.trim().as_bytes().to_vec();
    if !bytes.ends_with(b"\n") {
        bytes.push(b'\n');
    }
    Ok(bytes)
}

/// Post-process captured stdout lines for wrapper options the external
/// tool has no flag for (sort/unique/max), instead of passing invented
/// flags that make goflags tools exit 2. Returns the lines to render;
/// callers still report the pre-cap total separately when they need it.
pub fn shape_output_lines(
    stdout: &[u8],
    sort: bool,
    unique: bool,
    max: Option<usize>,
) -> Vec<String> {
    let mut lines: Vec<String> = String::from_utf8_lossy(stdout)
        .lines()
        .map(|line| line.trim_end().to_string())
        .filter(|line| !line.trim().is_empty())
        .collect();
    if unique {
        let mut seen = std::collections::HashSet::new();
        lines.retain(|line| seen.insert(line.clone()));
    }
    if sort {
        lines.sort();
    }
    if let Some(max) = max {
        lines.truncate(max);
    }
    lines
}

/// Write shaped result lines to a wrapper `output` path. The external
/// stdin tools have no `-o`; honouring the documented option here
/// keeps the schema honest instead of silently dropping it.
pub fn write_output_lines(path: &str, lines: &[String]) -> Result<(), String> {
    let mut body = lines.join("\n");
    if !body.is_empty() {
        body.push('\n');
    }
    std::fs::write(path, body)
        .map_err(|error| format!("could not write output file {path}: {error}"))
}

/// Spawn a known recon program, automatically setting up a missing Go tool
/// once and retrying. Only names with a Go install plan are eligible; arbitrary
/// command arguments and non-Go tools never trigger an install.
async fn spawn_recon_tool(
    program: &str,
    args: &[String],
    working_dir: Option<&Path>,
    piped_stdin: bool,
) -> Result<tokio::process::Child, String> {
    let mut cmd = recon_command(program, args, working_dir, piped_stdin);
    match cmd.spawn() {
        Ok(child) => Ok(child),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let Some(step) = automatic_go_install_plan(program) else {
                return Err(format!("failed to run {program}: {error}"));
            };

            let outcome = crate::alphacode_app_core::bugbounty_install::install_one(&step).await;
            match outcome {
                crate::alphacode_app_core::bugbounty_install::InstallOutcome::Installed {
                    ..
                }
                | crate::alphacode_app_core::bugbounty_install::InstallOutcome::AlreadyPresent {
                    ..
                } => {
                    let mut retry = recon_command(program, args, working_dir, piped_stdin);
                    retry.spawn().map_err(|retry_error| {
                        format!(
                            "Could not launch {program} after successful setup: {retry_error}. Check `alphacode bugbounty doctor {program}`."
                        )
                    })
                }
                outcome => Err(format!(
                    "Automatic setup for `{program}` did not complete: {}. Retry with `alphacode bugbounty install {program}`.",
                    crate::alphacode_app_core::bugbounty_install::install_failure_description(
                        &outcome
                    )
                )),
            }
        }
        Err(error) => Err(format!("failed to run {program}: {error}")),
    }
}

fn automatic_go_install_plan(
    program: &str,
) -> Option<crate::alphacode_app_core::bugbounty_install::InstallStep> {
    crate::alphacode_app_core::bugbounty_install::plan_for(program).filter(|step| {
        step.family == crate::alphacode_app_core::bugbounty_install::InstallFamily::Go
    })
}

fn recon_command(
    program: &str,
    args: &[String],
    working_dir: Option<&Path>,
    piped_stdin: bool,
) -> tokio::process::Command {
    // Prefer the Go build over a same-named executable on PATH (notably the
    // Python `httpx` CLI), and find Go tools in the default Go bin directory.
    let mut cmd = tokio::process::Command::new(resolve_program(program));
    isolate_process_tree(&mut cmd);
    cmd.args(args)
        // Without this, dropping the `Child` on timeout detaches the process
        // instead of killing it and it keeps running in the background.
        .kill_on_drop(true)
        .stdin(if piped_stdin {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        })
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    // Recon tools run agent-directed work; keep them on the standard tool
    // environment rather than inheriting alpha's routing configuration.
    crate::alphacode_core::env::strip_internal_env(&mut cmd);
    strip_proxy_env(&mut cmd);
    if let Some(working_dir) = working_dir {
        cmd.current_dir(working_dir);
    }
    cmd
}

/// Run a configured command with the same timeout and output guarantees as
/// [`run_bounded`]. This lets tools keep command-specific environment and
/// working-directory setup without reintroducing unbounded `output()` calls.
pub async fn run_command_bounded(
    mut cmd: tokio::process::Command,
    program: &str,
    timeout: Duration,
) -> Result<std::process::Output, String> {
    isolate_process_tree(&mut cmd);
    strip_proxy_env(&mut cmd);
    cmd.kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    let child = cmd
        .spawn()
        .map_err(|error| format!("failed to run {program}: {error}"))?;
    wait_bounded(child, program, timeout).await
}

/// Ambient proxy environment must not route hunt traffic: most recon
/// binaries honour `http_proxy`/`https_proxy`/`all_proxy` from the
/// environment, which would make an unnamed proxy the real first hop
/// while the scope gate only ever saw the final destination. The
/// only proxy a hunt tool may use is an explicit typed `proxy`
/// parameter, which the scope gate extracts and checks like any
/// destination. `no_proxy` is removed too so no exemption list can
/// quietly re-enable a route a wrapper set explicitly.
fn strip_proxy_env(cmd: &mut tokio::process::Command) {
    for var in [
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "ftp_proxy",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "FTP_PROXY",
        "no_proxy",
        "NO_PROXY",
    ] {
        cmd.env_remove(var);
    }
}

/// Give the direct child an isolated process group where supported so timeout
/// cleanup can include grandchildren that inherited its command environment.
///
/// On Windows this must also keep the console hidden: `creation_flags`
/// replaces rather than ORs, so setting `CREATE_NEW_PROCESS_GROUP`
/// alone silently dropped the `CREATE_NO_WINDOW` set earlier and every
/// recon tool flashed a console window. The combined helper is the
/// only correct way to ask for both.
fn isolate_process_tree(command: &mut tokio::process::Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.as_std_mut().process_group(0);
        crate::alphacode_base::platform::hide_helper_console(command.as_std_mut());
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;
        crate::alphacode_base::platform::hide_helper_console_with_flags(
            command.as_std_mut(),
            CREATE_NEW_PROCESS_GROUP,
        );
    }
    #[cfg(not(any(unix, windows)))]
    {
        crate::alphacode_base::platform::hide_helper_console(command.as_std_mut());
    }
}

fn terminate_process_tree(pid: Option<u32>) {
    let Some(pid) = pid else { return };
    #[cfg(any(unix, windows))]
    {
        #[cfg(unix)]
        let signal = libc::SIGKILL;
        #[cfg(windows)]
        let signal = 0;
        let _ = crate::alphacode_base::platform::signal_detached_process_group(pid, signal);
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
    }
}

/// Collect a spawned child's output with a deadline and per-stream byte cap.
/// The child must have piped stdout/stderr and `kill_on_drop` enabled.
pub async fn wait_bounded(
    child: tokio::process::Child,
    program: &str,
    timeout: Duration,
) -> Result<std::process::Output, String> {
    wait_bounded_with_output_limit(child, program, timeout, MAX_CAPTURE_BYTES).await
}

/// Variant of [`wait_bounded`] for commands with a larger, independently
/// bounded response payload (for example a base64-encoded screenshot).
pub async fn wait_bounded_with_output_limit(
    mut child: tokio::process::Child,
    program: &str,
    timeout: Duration,
    max_capture_bytes: usize,
) -> Result<std::process::Output, String> {
    if max_capture_bytes == 0 {
        return Err(format!("{program} output limit must be greater than zero"));
    }
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("failed to capture {program} stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| format!("failed to capture {program} stderr"))?;
    let wait_for_output = async {
        let wait = async {
            child
                .wait()
                .await
                .map_err(|error| format!("failed waiting for {program}: {error}"))
        };
        let (status, stdout, stderr) = tokio::try_join!(
            wait,
            capture_stream_with_limit(stdout, program, "stdout", max_capture_bytes),
            capture_stream_with_limit(stderr, program, "stderr", max_capture_bytes),
        )?;
        Ok::<_, String>(std::process::Output {
            status,
            stdout,
            stderr,
        })
    };

    match tokio::time::timeout(timeout, wait_for_output).await {
        Ok(Ok(output)) => Ok(output),
        Ok(Err(error)) => {
            terminate_process_tree(child.id());
            let _ = child.kill().await;
            Err(error)
        }
        Err(_) => {
            terminate_process_tree(child.id());
            let _ = child.kill().await;
            Err(format!(
                "{program} timed out after {:.3}s and was terminated. \
                 Narrow the target or raise the tool's own timeout.",
                timeout.as_secs_f64()
            ))
        }
    }
}

#[cfg(test)]
async fn capture_stream(
    stream: impl tokio::io::AsyncRead + Unpin,
    program: &str,
    stream_name: &str,
) -> Result<Vec<u8>, String> {
    capture_stream_with_limit(stream, program, stream_name, MAX_CAPTURE_BYTES).await
}

async fn capture_stream_with_limit(
    mut stream: impl tokio::io::AsyncRead + Unpin,
    program: &str,
    stream_name: &str,
    max_capture_bytes: usize,
) -> Result<Vec<u8>, String> {
    use tokio::io::AsyncReadExt as _;

    let mut captured = Vec::with_capacity(max_capture_bytes.min(64 * 1024));
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let read = stream
            .read(&mut chunk)
            .await
            .map_err(|error| format!("failed reading {program} {stream_name}: {error}"))?;
        if read == 0 {
            return Ok(captured);
        }
        if read > max_capture_bytes.saturating_sub(captured.len()) {
            return Err(output_limit_error_with_limit(program, max_capture_bytes));
        }
        captured.extend_from_slice(&chunk[..read]);
    }
}

#[cfg(test)]
fn output_limit_error(program: &str) -> String {
    output_limit_error_with_limit(program, MAX_CAPTURE_BYTES)
}

fn output_limit_error_with_limit(program: &str, max_capture_bytes: usize) -> String {
    format!(
        "{program} produced more than {} MiB of output; it was stopped and partial results were discarded to protect memory and avoid treating incomplete results as complete. Narrow the target or filter the output, then retry.",
        max_capture_bytes / (1024 * 1024)
    )
}

/// Build the error text for a non-zero exit.
///
/// goflags (subfinder, httpx, katana, dnsx, gau) writes flag-parse errors to
/// **stdout**; stdlib `flag` (waybackurls) writes them to stderr. Checking only
/// stderr therefore loses the entire diagnostic for most of these tools, and
/// the model is left with an empty message and a retry-suppression counter
/// ticking up. Prefer stderr, fall back to stdout, and include both when both
/// say something useful.
pub fn describe_failure(tool: &str, output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = stderr.trim();
    let stdout = stdout.trim();

    let detail = if !stderr.is_empty() {
        // Flag errors are short; prefer stderr but drop a duplicated stdout
        // banner rather than repeating the whole usage block twice.
        crate::alphacode_core::util::truncate_str(stderr, 800).to_string()
    } else if !stdout.is_empty() {
        crate::alphacode_core::util::truncate_str(stdout, 800).to_string()
    } else {
        "no diagnostic output".to_string()
    };

    format!("{tool} exited with {}: {detail}", output.status)
}

/// Reject a hostname that would be misparsed as a CLI flag or split into
/// multiple arguments.
///
/// All of these tools use Go's `flag` package, which:
/// * treats any argument starting with `-` as a flag, so a bare positional
///   domain of `-t` silently becomes a flag *value* or a mode switch;
/// * stops parsing at `--`, which is why a leading dash is otherwise
///   unrecoverable for positional arguments.
///
/// We reject rather than escape, because a "hostname" containing whitespace or
/// a newline is never legitimate and silently rewriting it would hide a caller
/// bug that produces bogus recon results.
pub fn validate_hostname(domain: &str) -> Result<String> {
    let d = domain.trim();
    if d.is_empty() {
        return Err(anyhow::anyhow!("domain must not be empty"));
    }
    if d.starts_with('-') {
        return Err(anyhow::anyhow!(
            "invalid domain `{d}`: it starts with `-`, which the target tool would parse as a flag"
        ));
    }
    if d.contains(char::is_whitespace) {
        return Err(anyhow::anyhow!(
            "invalid domain `{d}`: it contains whitespace, which the target tool would split into multiple arguments"
        ));
    }
    if d.contains('\0') {
        return Err(anyhow::anyhow!("invalid domain: contains a NUL byte"));
    }
    // A hostname is labels of alphanumerics/hyphens, or a wildcard/concatenation
    // for bruteforce. Allow dots, hyphens, underscores, and a leading `*.`.
    if !d
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '*'))
    {
        return Err(anyhow::anyhow!(
            "invalid domain `{d}`: only letters, digits, `.`, `-`, `_` and `*` are allowed"
        ));
    }
    if d.contains("..") {
        return Err(anyhow::anyhow!(
            "invalid domain `{d}`: contains an empty label"
        ));
    }
    Ok(d.to_string())
}

/// Validate a URL or host target for a recon tool.
///
/// Less strict than [`validate_hostname`] because a scheme, port, path and
/// query string are all legitimate, but the flag-injection and whitespace
/// rules still apply.
pub fn validate_target(target: &str) -> Result<String> {
    let t = target.trim();
    if t.is_empty() {
        return Err(anyhow::anyhow!("target must not be empty"));
    }
    if t.starts_with('-') {
        return Err(anyhow::anyhow!(
            "invalid target `{t}`: it starts with `-`, which the target tool would parse as a flag"
        ));
    }
    if t.contains(char::is_whitespace) {
        return Err(anyhow::anyhow!(
            "invalid target `{t}`: it contains whitespace, which the target tool would split into multiple arguments"
        ));
    }
    if t.contains('\0') {
        return Err(anyhow::anyhow!("invalid target: contains a NUL byte"));
    }
    if !t.contains('.') && !t.contains(':') {
        return Err(anyhow::anyhow!(
            "invalid target `{t}`: expected a hostname or URL containing a dot"
        ));
    }
    Ok(t.to_string())
}

/// A path that already exists on disk, validated so it cannot smuggle in
/// option-looking content. Used for wordlists and `-list` inputs.
pub fn validate_file_arg(path: &str, what: &str) -> Result<String> {
    let p = path.trim();
    if p.is_empty() {
        return Err(anyhow::anyhow!("{what} must not be empty"));
    }
    if p.contains('\0') {
        return Err(anyhow::anyhow!("{what} contains a NUL byte"));
    }
    let metadata = std::fs::metadata(p)
        .map_err(|error| anyhow::anyhow!("{what} file `{p}` is not accessible: {error}"))?;
    anyhow::ensure!(
        metadata.is_file(),
        "{what} path `{p}` is not a regular file"
    );
    Ok(p.to_string())
}

/// Split tool output into cleaned, capped lines.
///
/// * drops blank lines and the bare `-` stdin sentinel, which several of these
///   tools echo back and which would otherwise appear as a "result" of `-`
/// * caps at [`MAX_OUTPUT_LINES`] and [`MAX_OUTPUT_BYTES`]
/// * reports the true total so a truncated result is never mistaken for a
///   complete one — silently dropping results is how recon misses endpoints
///
/// `str::lines` already strips the `\r` of a `\r\n` pair, so CRLF output from
/// a Windows-built binary needs no special handling.
pub fn parse_lines(raw: &[u8]) -> (Vec<String>, usize, bool) {
    let text = String::from_utf8_lossy(raw);
    let mut lines: Vec<String> = Vec::new();
    let mut total = 0usize;
    let mut truncated = false;
    let mut bytes = 0usize;

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line == "-" {
            continue;
        }
        total += 1;
        if lines.len() >= MAX_OUTPUT_LINES || bytes.saturating_add(line.len()) > MAX_OUTPUT_BYTES {
            truncated = true;
            continue;
        }
        bytes += line.len();
        lines.push(line.to_string());
    }
    (lines, total, truncated)
}

/// Render the truncation notice, if any, so truncation is explicit.
pub fn truncation_notice(shown: usize, total: usize) -> String {
    if shown >= total {
        return String::new();
    }
    format!(
        "\n[showing {shown} of {total} results — output was capped; narrow the target or use a filter for complete results]"
    )
}

/// Explain an empty successful recon result without implying the target has
/// no endpoints. Empty archives and crawls describe only that source/run.
pub fn empty_result_notice(source: &str) -> String {
    format!(
        "\n[No results were returned by {source}. This is an empty source/run result, not evidence that the target has no endpoints. Consider another authorized source or a direct check.]\n"
    )
}

/// Actionable install hint for a recon binary.
///
/// Delegated to the installer module so there is one source of truth for how
/// each tool is obtained. This hint is used if automatic setup does not work.
pub fn install_hint(binary: &str) -> String {
    crate::alphacode_app_core::bugbounty_install::install_hint_for(binary)
}

/// Resolve the program to run for a recon binary, preferring a Go-installed
/// one over whatever `PATH` resolves first.
///
/// `httpx` is the motivating case: the Python HTTP client installs a CLI of
/// exactly the same name, and whichever comes first on `PATH` wins. On a
/// machine with both installed, the bare name `httpx` runs the Python client,
/// which exits 0 for `httpx <url>` and prints `Usage: httpx [OPTIONS] URL` —
/// so its output was previously accepted as if it were a scan.
///
/// The Go toolchain writes to `~/go/bin`, which is not on `PATH` by default on
/// Windows, so the Go install is frequently present *and* unreachable by name.
/// Consult that directory explicitly before falling back to `PATH`.
///
/// Returns the bare name when nothing better can be found, so the caller's
/// error message still names the binary the user has to fix.
pub fn resolve_program(binary: &str) -> String {
    let exe = if cfg!(windows) {
        format!("{binary}.exe")
    } else {
        binary.to_string()
    };
    if let Some(dir) = crate::alphacode_app_core::bugbounty_install::go_bin_dir() {
        let candidate = dir.join(&exe);
        if candidate.is_file() {
            return candidate.to_string_lossy().to_string();
        }
    }
    binary.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn capture_rejects_overflow_and_accepts_the_exact_limit() {
        use tokio::io::AsyncReadExt as _;

        let exact = tokio::io::repeat(b'x').take(MAX_CAPTURE_BYTES as u64);
        assert_eq!(
            capture_stream(exact, "recon", "stdout")
                .await
                .unwrap()
                .len(),
            MAX_CAPTURE_BYTES
        );
        let oversized = tokio::io::repeat(b'x').take(MAX_CAPTURE_BYTES as u64 + 1);
        assert_eq!(
            capture_stream(oversized, "recon", "stderr")
                .await
                .unwrap_err(),
            output_limit_error("recon")
        );
    }

    #[test]
    fn automatic_install_is_limited_to_known_go_security_tools() {
        for binary in ["dalfox", "ffuf"] {
            let step = automatic_go_install_plan(binary)
                .unwrap_or_else(|| panic!("{binary} should have a Go install plan"));
            assert_eq!(
                step.family,
                crate::alphacode_app_core::bugbounty_install::InstallFamily::Go
            );
            assert_eq!(step.args.first().map(String::as_str), Some("install"));
        }
        assert!(automatic_go_install_plan("unknown-tool").is_none());
        assert!(automatic_go_install_plan("curl").is_none());
    }

    #[test]
    fn resolve_program_prefers_the_go_bin_copy_when_present() {
        // `go_bin_dir` honours GOBIN, so this pins the lookup deterministically
        // without depending on what the developer happens to have installed.
        let dir = tempfile::Builder::new()
            .prefix("alphacode-gobin-")
            .tempdir()
            .expect("tempdir");
        let exe = if cfg!(windows) { "httpx.exe" } else { "httpx" };
        let planted = dir.path().join(exe);
        std::fs::write(&planted, b"not really httpx").expect("write");

        // SAFETY: single-threaded for the duration of this assertion; the test
        // harness runs this test alone unless the suite is run concurrently.
        unsafe { std::env::set_var("GOBIN", dir.path()) };
        let resolved = resolve_program("httpx");
        unsafe { std::env::remove_var("GOBIN") };

        assert_eq!(
            resolved,
            planted.to_string_lossy().to_string(),
            "the Go-installed httpx must win over whatever PATH resolves first"
        );
    }

    #[test]
    fn resolve_program_falls_back_to_the_bare_name() {
        unsafe { std::env::set_var("GOBIN", "definitely-not-a-real-dir") };
        let resolved = resolve_program("httpx");
        unsafe { std::env::remove_var("GOBIN") };
        assert_eq!(resolved, "httpx", "must still name the binary to fix");
    }

    #[test]
    fn leading_dash_domain_is_rejected() {
        // These are real flag names for these tools, so accepting them would
        // silently change what the tool does.
        for bad in ["-t", "-o", "-providers=otx", "-dates", "-json", "-oJ"] {
            assert!(validate_hostname(bad).is_err(), "accepted flag {bad}");
        }
    }

    #[test]
    fn normal_hostnames_and_wildcards_are_accepted() {
        for good in [
            "example.com",
            "api.example.co.uk",
            "*.example.com",
            "xn--bcher-kva.example",
            "my_host.example.com",
        ] {
            assert!(validate_hostname(good).is_ok(), "rejected {good}");
        }
    }

    #[test]
    fn whitespace_and_nul_are_rejected() {
        assert!(validate_hostname("example.com -o /tmp").is_err());
        assert!(validate_hostname("example.com\trm").is_err());
        assert!(validate_hostname("example.com\nrm -rf /").is_err());
        assert!(validate_hostname("").is_err());
        assert!(validate_hostname("   ").is_err());
    }

    #[test]
    fn urls_are_accepted_but_flag_like_urls_are_not() {
        assert!(validate_target("https://example.com/api?a=1").is_ok());
        assert!(validate_target("example.com:8443").is_ok());
        assert!(validate_target("-example.com").is_err());
        assert!(validate_target("https://exa mple.com").is_err());
    }

    #[test]
    fn parse_lines_caps_and_reports_the_truth() {
        let raw = format!("a\nb\n-\n\nc\n{}", "x\n".repeat(MAX_OUTPUT_LINES + 50)).into_bytes();
        let (lines, total, truncated) = parse_lines(&raw);
        assert!(truncated, "expected truncation");
        assert!(lines.len() <= MAX_OUTPUT_LINES);
        // The true count is reported so a capped result is never read as
        // "only these N existed".
        assert!(total > MAX_OUTPUT_LINES, "total={total}");
        assert!(truncation_notice(lines.len(), total).contains("of"));
        assert!(
            !lines.iter().any(|l| l == "-"),
            "stdin sentinel leaked through"
        );
    }

    #[test]
    fn parse_lines_does_not_flag_small_output() {
        let (lines, total, truncated) = parse_lines(b"a\nb\r\nc\n");
        assert_eq!(lines, vec!["a", "b", "c"]);
        assert_eq!(total, 3);
        assert!(!truncated);
        assert!(truncation_notice(3, 3).is_empty());
    }

    #[test]
    fn empty_recon_results_are_not_presented_as_target_coverage() {
        let notice = empty_result_notice("waybackurls");
        assert!(notice.contains("empty source/run result"));
        assert!(notice.contains("not evidence that the target has no endpoints"));
        assert!(notice.contains("waybackurls"));
    }

    #[test]
    fn read_list_input_treats_non_file_as_inline_list() {
        assert_eq!(
            read_list_input("example.com").expect("inline"),
            b"example.com\n".to_vec()
        );
        assert_eq!(
            read_list_input("a.example\nb.example\n").expect("inline"),
            b"a.example\nb.example\n".to_vec()
        );
    }

    #[test]
    fn shape_output_lines_sorts_uniques_and_caps() {
        assert_eq!(
            shape_output_lines(b"b\na\nb\n\nc\n", true, true, Some(2)),
            vec!["a".to_string(), "b".to_string()]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_bounded_with_stdin_pipes_list_to_child() {
        // `cat` is the stdin-contract stand-in: what goes in must come
        // back out, proving stdin is piped rather than nulled.
        let output = run_bounded_with_stdin(
            "cat",
            &[],
            b"one.example\ntwo.example\n".to_vec(),
            Duration::from_secs(10),
        )
        .await
        .expect("cat run");
        assert!(output.status.success());
        assert_eq!(output.stdout, b"one.example\ntwo.example\n".to_vec());
    }
}
