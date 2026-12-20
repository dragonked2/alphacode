//! Pure command-string rewrites for the bash tool (AlphaBench
//! post-mortem P2). No crate dependencies: this module compiles
//! standalone under `rustc --test`, so its unit tests can run on this
//! VM where the full lib test binary OOMs.

#[cfg(test)]
#[path = "timeout_wrapper_tests.rs"]
mod tests;

/// Convert a leading GNU `timeout` wrapper into the tool's own timeout.
///
/// Measured failure (AlphaBench post-mortem, 2026-12-08): `timeout 200`
/// and `timeout 280` wrappers around long sweeps hit exit 124 and the
/// work was discarded — the shell utility kills the child and its
/// partial output is lost. The bash tool's own `timeout` parameter
/// instead promotes the command to the background and preserves its
/// output. When a command starts with `timeout [options] <duration>
/// <command>`, strip the wrapper and return the duration in
/// milliseconds so the caller can set the tool timeout instead.
/// Returns `None` when the command does not start with a parseable
/// `timeout` wrapper (including a bare `timeout` with no command,
/// which is left for the shell to reject).
pub(crate) fn strip_timeout_wrapper(command: &str) -> Option<(u64, String)> {
    let trimmed = command.trim_start();
    let leading = command.len() - trimmed.len();
    let mut rest = trimmed;
    if !rest.starts_with("timeout") {
        return None;
    }
    rest = &rest["timeout".len()..];
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        // `timeoutx`, `timeout2` — not the utility.
        return None;
    }
    // Skip GNU timeout options: --signal=TERM, -s TERM, --kill-after=30,
    // -k 30, --preserve-status, --foreground, -v. An option that takes a
    // value consumes the next token too.
    loop {
        rest = rest.trim_start();
        if let Some(flag) = rest.strip_prefix("--") {
            let (name, tail) = match flag.find(char::is_whitespace) {
                Some(idx) => (&flag[..idx], &flag[idx..]),
                None => (flag, ""),
            };
            let base = name.split('=').next().unwrap_or(name);
            match base {
                "signal" | "kill-after" => {
                    // `--signal TERM` (space form) consumes the next token;
                    // `--signal=TERM` carries its value already.
                    if !name.contains('=') {
                        let tail = tail.trim_start();
                        rest = match tail.find(char::is_whitespace) {
                            Some(idx) => &tail[idx..],
                            None => "",
                        };
                    } else {
                        rest = tail;
                    }
                }
                "preserve-status" | "foreground" | "verbose" | "help" | "version" => {
                    rest = tail;
                }
                _ => {
                    // Unknown long option: not a wrapper we understand.
                    return None;
                }
            }
        } else if let Some(short) = rest.strip_prefix('-') {
            let (name, tail) = match short.find(char::is_whitespace) {
                Some(idx) => (&short[..idx], &short[idx..]),
                None => (short, ""),
            };
            match name {
                "s" | "k" => {
                    // `-s TERM` / `-k 30` consume the next token.
                    let tail = tail.trim_start();
                    rest = match tail.find(char::is_whitespace) {
                        Some(idx) => &tail[idx..],
                        None => "",
                    };
                }
                "v" => rest = tail,
                _ => return None,
            }
        } else {
            break;
        }
    }
    // The next token must be a duration: `200`, `200s`, `5m`, `2h`, `1.5`.
    let duration_token = rest.split_whitespace().next()?;
    let milliseconds = parse_timeout_duration_ms(duration_token)?;
    // GNU timeout treats zero as "no timeout". Leave that wrapper intact so
    // the shell preserves its semantics instead of passing a zero-millisecond
    // deadline to the tool and terminating the command immediately.
    if milliseconds == 0 {
        return None;
    }
    let after_duration = &rest[duration_token.len()..];
    let inner = after_duration.trim_start();
    if inner.is_empty() {
        return None;
    }
    Some((
        milliseconds,
        format!("{}{}", &command[..leading], inner),
    ))
}

/// Parse a GNU timeout duration without discarding fractional seconds.
/// Rounding up to the next millisecond prevents a positive sub-millisecond
/// duration from becoming an immediate zero-timeout command.
fn parse_timeout_duration_ms(token: &str) -> Option<u64> {
    let (number, multiplier) = match token.chars().last()? {
        's' => (&token[..token.len() - 1], 1_000.0),
        'm' => (&token[..token.len() - 1], 60_000.0),
        'h' => (&token[..token.len() - 1], 3_600_000.0),
        'd' => (&token[..token.len() - 1], 86_400_000.0),
        _ => (token, 1_000.0),
    };
    let value: f64 = number.parse().ok()?;
    let milliseconds = value * multiplier;
    if !milliseconds.is_finite() || milliseconds < 0.0 {
        return None;
    }
    Some(milliseconds.ceil().min(u64::MAX as f64) as u64)
}

/// Parse a GNU `timeout` duration: a number with an optional `s`/`m`/`h`/
/// `d` suffix. Returns seconds.
#[cfg(test)]
pub(crate) fn parse_timeout_duration(token: &str) -> Option<u64> {
    let (number, multiplier) = match token.chars().last()? {
        's' => (&token[..token.len() - 1], 1u64),
        'm' => (&token[..token.len() - 1], 60u64),
        'h' => (&token[..token.len() - 1], 3600u64),
        'd' => (&token[..token.len() - 1], 86400u64),
        _ => (token, 1u64),
    };
    let value: f64 = number.parse().ok()?;
    let seconds = value * multiplier as f64;
    if !value.is_finite() || !seconds.is_finite() || value < 0.0 {
        return None;
    }
    Some(seconds as u64)
}

/// Convert POSIX drive paths (`/c/Users/...`) to Windows paths
/// (`C:/Users/...`) in a command string.
///
/// Measured failure (AlphaBench post-mortem, 2026-12-08): a Python
/// script given a `/c/Users/...` path failed with FileNotFoundError
/// because native Windows Python does not understand the Git Bash
/// drive prefix. Only tokens that start a word with `/<letter>/`
/// are rewritten — URLs, flags and relative paths are untouched.
/// Applied on Windows only; the function itself is pure and tested
/// on every platform, so it is kept (not dead-code-gated) on Linux.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn convert_posix_drive_paths(command: &str) -> String {
    let mut out = String::with_capacity(command.len());
    let bytes = command.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let at_word_start = i == 0
            || bytes[i - 1].is_ascii_whitespace()
            || matches!(bytes[i - 1], b'"' | b'\'' | b'=' | b'(');
        if at_word_start
            && bytes[i] == b'/'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_alphabetic()
            && bytes[i + 2] == b'/'
        {
            out.push(bytes[i + 1].to_ascii_uppercase() as char);
            out.push(':');
            out.push('/');
            i += 3;
        } else {
            // Copy one UTF-8 char.
            let ch_len = command[i..]
                .chars()
                .next()
                .map(|c| c.len_utf8())
                .unwrap_or(1);
            out.push_str(&command[i..i + ch_len]);
            i += ch_len;
        }
    }
    out
}
