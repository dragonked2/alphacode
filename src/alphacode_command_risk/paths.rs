//! Path classification: the safety-critical core.
//!
//! Correctness here matters more than anywhere else in the crate, because the
//! catastrophic tier is the one protection that cannot be talked around. It is
//! therefore written to be **absolute and simple**: a small set of paths that
//! may never be recursively destroyed, compared after normalization, with no
//! dependence on correctly understanding the surrounding command.

use super::{RiskContext, RiskFinding, RiskLevel};
use std::path::{Component, Path, PathBuf};

/// Credential stores. Protected *recursively*: destroying a single private key
/// inside `~/.ssh` is as damaging as destroying the directory, so containment
/// matters here and exact-match alone would leave an obvious hole.
const PROTECTED_CREDENTIAL_SUBPATHS: &[&str] = &[".ssh", ".gnupg", ".aws", ".kube", ".docker"];

/// Directories whose *wholesale* destruction is unacceptable, but whose
/// individual files are legitimately edited and removed all the time. Matched
/// exactly, so `~/.config` is protected while `~/.config/app/stale.toml` is not.
const PROTECTED_HOME_SUBPATHS: &[&str] = &[
    ".config",
    ".alphacode",
    ".claude",
    ".local",
    ".local/share",
    "Documents",
    "Desktop",
];

/// Absolute system paths that must never be recursively destroyed.
const PROTECTED_SYSTEM_PATHS: &[&str] = &[
    "/",
    "/bin",
    "/boot",
    "/dev",
    "/etc",
    "/lib",
    "/lib64",
    "/opt",
    "/proc",
    "/root",
    "/sbin",
    "/srv",
    "/sys",
    "/usr",
    "/var",
    "/var/lib",
    "/Applications",
    "/System",
    "/Library",
    "/Users",
    "/home",
    // macOS canonical spellings: /etc, /var and /tmp are symlinks into
    // /private, so a canonicalized target arrives as /private/etc/... and
    // must match the same protection as its /etc spelling. (/private/tmp
    // is deliberately absent: it is the temp root.)
    "/private",
    "/private/etc",
    "/private/var",
];

/// System paths where the *contents* are as critical as the directory itself,
/// so deleting a single file inside them is also unacceptable.
const SYSTEM_PATHS_PROTECTED_RECURSIVELY: &[&str] = &[
    "/bin",
    "/boot",
    "/dev",
    "/etc",
    "/lib",
    "/lib64",
    "/proc",
    "/sbin",
    "/sys",
    "/usr",
    "/var/lib",
    "/System",
    "/Library",
    // Canonical macOS spelling of /etc (see PROTECTED_SYSTEM_PATHS).
    // /private/var stays exact-match only, mirroring /var: per-user temp
    // directories live under /private/var/folders.
    "/private/etc",
];

/// Windows system roots, in the several spellings a shell can produce.
///
/// These are matched as *prefixes* (see [`matches_protected`]), so each entry
/// means "this directory and everything under it". `c:/users` is deliberately
/// kept out of this list and handled by [`WINDOWS_USERS_ROOT`] below, which
/// exempts the working directory.
///
/// The set is applied to *every* drive letter, not just `c:` — see
/// [`is_windows_system_root`].
const PROTECTED_WINDOWS_PATHS: &[&str] = &[
    "c:/",
    "c:/windows",
    "c:/windows/system32",
    "c:/program files",
    "c:/program files (x86)",
    "c:/programdata",
];

/// `C:\Users` — protected as a prefix, *except* inside the working directory.
///
/// A prefix rule here is over-broad on a default Windows install: the standard
/// layout is `C:\Users\<name>\...\<repo>`, so `rm -f main.rs` and `rm -rf
/// target` inside the repository the agent was working in both start with
/// `c:/users` and were classified catastrophic. That made the agent unable to
/// delete a single file in its own project. A project directory is not a system
/// path, so the working directory is exempted; every other profile, plus
/// `Public` and `Default`, stays protected, and the user's own home directory
/// and the credential stores beneath it are covered separately further down.
/// This mirrors how the POSIX lists deliberately exclude `/Users` and `/home`
/// from their recursive set.
const WINDOWS_USERS_ROOT: &str = "c:/users";

/// Whether `raw` names one of the three safe device sinks, tolerating the
/// punctuation that can trail the token without belonging to it.
///
/// `RESP=$(curl ... 2>/dev/null)` closes the command substitution with `)`, so
/// the token arrives as `/dev/null)`. Compared literally that is not one of the
/// sinks, and a routine stderr discard was graded as a write to an unknown path
/// outside the working directory.
///
/// The characters below are only ever stripped in order to *recognise* a safe
/// sink, so this can never skip a target that is not already safe to write:
/// `/dev/nullX` still falls through and is graded as a real device node.
fn is_safe_device_sink_looking_at_raw(raw: &str) -> bool {
    let trimmed = raw.trim_end_matches([')', ';', ',', '&', '|']);
    is_safe_device_sink(Path::new(trimmed))
}

/// Whether `path` is the working directory or sits inside it.
///
/// This is the same comparison [`is_catastrophic_target`] uses to scope its
/// `C:\Users` exemption to paths the session is *not* already writing in: a
/// target under the working directory is graded on its own merits rather than
/// by which of its ancestors happens to be on a protected list.
///
/// Kept as a helper so the glob rule can ask the same question without
/// duplicating the comparison, and without editing the most safety-critical
/// predicate in the crate.
pub fn is_inside_working_dir(path: &Path, ctx: &RiskContext) -> bool {
    ctx.working_dir.as_ref().is_some_and(|dir| {
        let cwd = normalize_for_compare(&normalize(dir));
        let comparable = normalize_for_compare(&normalize(path));
        comparable == cwd || comparable.starts_with(&format!("{cwd}/"))
    })
}

/// If `comparable` begins with a single-letter drive root (`d:/`), return the
/// remainder with no leading slash; otherwise `None`.
fn drive_relative_tail(comparable: &str) -> Option<&str> {
    let bytes = comparable.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return None;
    }
    let rest = &comparable[2..];
    Some(rest.strip_prefix('/').unwrap_or(rest))
}

/// Whether `comparable` is a Windows system root on *any* drive.
///
/// The literal `c:`-rooted lists are not drive-agnostic, which meant `rm -rf
/// D:\` and `format d:` were only "outside the working directory" — and so were
/// allowed — while `rm -rf C:\` was catastrophic. A drive letter is just the
/// first path component, so recognise the shape instead of enumerating letters.
fn is_windows_system_root(comparable: &str) -> bool {
    matches!(
        drive_relative_tail(comparable),
        Some(
            "" | "windows"
                | "windows/system32"
                | "program files"
                | "program files (x86)"
                | "programdata"
        )
    )
}

/// Windows paths whose *contents* are as sensitive as the directory.
const WINDOWS_PATHS_PROTECTED_RECURSIVELY: &[&str] = &[
    "c:/windows",
    "c:/program files",
    "c:/program files (x86)",
    "c:/programdata",
];

/// The set of paths this policy protects, exposed for testing and docs.
pub struct ProtectedPaths;

impl ProtectedPaths {
    pub fn home_subpaths() -> &'static [&'static str] {
        PROTECTED_HOME_SUBPATHS
    }
    pub fn credential_subpaths() -> &'static [&'static str] {
        PROTECTED_CREDENTIAL_SUBPATHS
    }
    pub fn system_paths() -> &'static [&'static str] {
        PROTECTED_SYSTEM_PATHS
    }
    pub fn recursive_system_paths() -> &'static [&'static str] {
        SYSTEM_PATHS_PROTECTED_RECURSIVELY
    }
}

/// The scratch directory a tool shell would actually see, before any
/// disposable-root validation: `$ALPHACODE_SCRATCH_DIR` when the process
/// carries it, else the derived `<alphacode home>/scratch` — the same
/// derivation the bash tool's `tool_scratch_dir` performs before exporting
/// the variable (and `TMPDIR`) to tool shells.
///
/// Expansion resolves to this value *unvalidated*, exactly as `$HOME`
/// resolves to the home directory unvalidated: grading then decides what
/// the resolved path deserves. A poisoned value (`ALPHACODE_SCRATCH_DIR=/`)
/// therefore expands to `/` and is denied as catastrophic, instead of
/// staying an opaque "runtime-computed" target that a justification could
/// release. Validation ([`acceptable_temp_root`]) gates only the
/// *disposable exemption* in [`is_disposable_path`], never the resolution.
fn scratch_dir_candidate() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("ALPHACODE_SCRATCH_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(value));
    }
    crate::storage::alphacode_dir()
        .ok()
        .map(|dir| dir.join("scratch"))
}

/// Whether `raw` still contains a substitution this crate cannot resolve.
///
/// The resolvable spellings — the home-indirection family plus `$TMPDIR`
/// and `$ALPHACODE_SCRATCH_DIR`, which [`expand`] resolves — are stripped
/// first. What remains (`$UNKNOWN`, `` `cmd` ``, `%FOO%`) is genuinely
/// computed at runtime and cannot be graded in advance. Before the scratch
/// and temp spellings were resolvable, every command that named a file
/// through them (`rm -rf $ALPHACODE_SCRATCH_DIR/run-12` — the cleanup the
/// bash tool's own guidance prescribes) graded as runtime-computed and was
/// held for justification.
pub fn has_unresolved_substitution(raw: &str) -> bool {
    let mut remainder = raw.to_string();
    for resolved in [
        "${HOME}",
        "$HOME",
        "${USERPROFILE}",
        "$USERPROFILE",
        "$env:USERPROFILE",
        "%USERPROFILE%",
        "${TMPDIR}",
        "$TMPDIR",
        "${ALPHACODE_SCRATCH_DIR}",
        "$ALPHACODE_SCRATCH_DIR",
    ] {
        remainder = remainder.replace(resolved, "");
    }
    remainder.contains(['$', '`', '%'])
}

/// The literal directory a runtime-computed target still names, when
/// every substitution in `expanded` is confined to its final component.
///
/// `headers_$(date +%s)` writes one file into a fully literal
/// directory: only the file's *name* is computed, not where it lives.
/// The substitution branch of [`classify_target`] used to escalate
/// such a target with a concrete target — and so hold it — purely
/// because a `$` appeared somewhere in the string, even when the
/// resolved path had already proved the directory. Returns the
/// directory when the confinement holds; `None` when a substitution
/// sits in a directory component (`$(pwd)/loot`, `$UNKNOWN_DIR/loot`)
/// or there is no literal directory at all, in which case the existing
/// runtime-computed escalation applies unchanged.
pub fn literal_directory_before_substitution(expanded: &Path) -> Option<PathBuf> {
    let text = expanded.to_string_lossy();
    let first = text.find(['$', '`', '%'])?;
    let prefix = &text[..first];
    let separator = prefix.rfind(['/', '\\'])?;
    // Strip every substitution span from the remainder: if a literal
    // separator survives outside one, a later component is also named
    // by the string, so the substitution is not confined to the tail.
    let remainder = strip_substitution_spans(&text[first..]);
    if remainder.contains(['/', '\\']) {
        return None;
    }
    if separator == 0 {
        return Some(PathBuf::from("/"));
    }
    Some(PathBuf::from(&prefix[..separator]))
}

/// Remove `$(...)`, `` `...` ``, `${...}`, `$VAR`, and `%VAR%` spans
/// from `text`, leaving only the literal characters between them, so a
/// caller can ask what a string still names once the computed parts
/// are gone — without evaluating any substitution. Unbalanced spans
/// consume the rest of the string, matching the tokenizer's fail-loud
/// treatment of an unbalanced `$(`.
fn strip_substitution_spans(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '`' => {
                for q in chars.by_ref() {
                    if q == '`' {
                        break;
                    }
                }
            }
            '$' => match chars.peek() {
                Some('(') => {
                    chars.next();
                    let mut depth = 1usize;
                    for q in chars.by_ref() {
                        match q {
                            '(' => depth += 1,
                            ')' => {
                                depth = depth.saturating_sub(1);
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Some('{') => {
                    chars.next();
                    for q in chars.by_ref() {
                        if q == '}' {
                            break;
                        }
                    }
                }
                _ => {
                    while let Some(&q) = chars.peek() {
                        if q.is_ascii_alphanumeric() || q == '_' {
                            chars.next();
                        } else {
                            break;
                        }
                    }
                }
            },
            '%' => {
                // A `%VAR%` span. A lone `%` (a format string, a
                // modulo) is literal text and stays.
                let mut name = String::new();
                let mut closed = false;
                while let Some(&q) = chars.peek() {
                    if q == '%' {
                        chars.next();
                        closed = true;
                        break;
                    }
                    if q.is_ascii_alphanumeric() || q == '_' {
                        name.push(q);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if !closed {
                    out.push('%');
                    out.push_str(&name);
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// Resolve `~`, `$HOME`, and relative paths into something comparable.
///
/// This is lexical only: it never touches the filesystem, so it is safe to call
/// on paths that do not exist and cannot be slowed down by a hostile argument.
pub fn expand(raw: &str, ctx: &RiskContext) -> PathBuf {
    let mut text = raw.to_string();

    // The tool-shell scratch spellings. Tool shells receive
    // `TMPDIR=$ALPHACODE_SCRATCH_DIR=<scratch>` from the bash tool, so these
    // variables have a known value at execution time; leaving them
    // unresolved graded every scratch cleanup as an unknown runtime target.
    // `$TMPDIR` prefers the process value when one is genuinely set (the
    // macOS per-user temp dir), else the scratch dir the tool shell will
    // actually see.
    if let Some(scratch) = scratch_dir_candidate() {
        let scratch_str = scratch.to_string_lossy().to_string();
        text = text.replace("${ALPHACODE_SCRATCH_DIR}", &scratch_str);
        text = text.replace("$ALPHACODE_SCRATCH_DIR", &scratch_str);
        let tmpdir = std::env::var("TMPDIR")
            .ok()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| scratch_str.clone());
        text = text.replace("${TMPDIR}", &tmpdir);
        text = text.replace("$TMPDIR", &tmpdir);
    }

    if let Some(home) = &ctx.home_dir {
        let home_str = home.to_string_lossy().to_string();
        // Order matters: replace the longer forms first.
        //
        // Only the home-indirection variables are resolved. These are the
        // spellings under which every supported shell names the user's home
        // directory, and all of them reach the same place:
        //
        //   $HOME / ${HOME}          POSIX sh, Git Bash
        //   $USERPROFILE             Git Bash, MSYS on Windows
        //   ${USERPROFILE}           braced form of the above
        //   $env:USERPROFILE         PowerShell
        //   %USERPROFILE%            cmd.exe
        //
        // Resolving them here is what lets `rm -rf $USERPROFILE` be *checked*
        // rather than waved through as an opaque substitution — the expanded
        // form lands in `is_catastrophic_target` and is denied.
        for var in [
            "${HOME}",
            "$HOME",
            "${USERPROFILE}",
            "$USERPROFILE",
            "$env:USERPROFILE",
            "%USERPROFILE%",
        ] {
            text = text.replace(var, &home_str);
        }
        if text == "~" {
            text = home_str.clone();
        } else if let Some(rest) = text.strip_prefix("~/") {
            text = format!("{home_str}/{rest}");
        }
    }

    // Parse explicit Windows drive paths independently of the host OS. The
    // assessor runs on Linux/macOS too, where `Path::is_absolute()` treats
    // `C:\Windows` as a relative filename. Joining it to the workspace then
    // hid protected Windows targets from policy checks and made cross-platform
    // command review unreliable.
    if has_windows_drive_prefix(&text) {
        return normalize(Path::new(&text.replace('\\', "/")));
    }

    let path = PathBuf::from(&text);
    if path.is_absolute() {
        return normalize(&path);
    }
    // On Windows a rooted path with no drive (`/etc/passwd`, `/c/Users/me`,
    // `/dev/sda`) is NOT `is_absolute()`, so it used to be joined onto the
    // working directory — which made every POSIX-style path look like an
    // ordinary in-project file and sail through as merely `Confirm`. The
    // bash tool schema explicitly tells the model to prefer forward slashes,
    // and Git Bash / MSYS / WSL shells all address the system drive that way,
    // so these spellings are exactly what we must understand.
    if text.starts_with('/') {
        // `/c/Users/...` is the Git-Bash mount of the system drive; map it to
        // `C:/Users/...` so it compares against the protected Windows set.
        let rest = text.trim_start_matches('/');
        let mut chars = rest.chars();
        if let (Some(drive), Some('/')) = (chars.next(), chars.next())
            && drive.is_ascii_alphabetic()
        {
            let mapped = format!("{drive}:/{}", &rest[drive.len_utf8() + 1..]);
            return normalize(&PathBuf::from(mapped));
        }
        // Keep a single root separator. Prepending a backslash to `/etc/...`
        // on Windows creates a UNC prefix (`\\/etc/...`), changing the path's
        // components and bypassing the protected POSIX-root comparisons.
        return normalize(&path);
    }
    // Relative paths resolve against the directory the shell is in when
    // they run: the `cd`-tracked resolution base when a `cd` segment moved
    // it, else the session's working directory. The *grading* comparisons
    // (inside/outside the working directory) keep using `working_dir`.
    let base = ctx.resolution_dir.as_ref().or(ctx.working_dir.as_ref());
    match base {
        Some(cwd) => normalize(&cwd.join(path)),
        None => path,
    }
}

/// Lexically remove `.` and `..` so `/home/u/../..` is seen as `/`.
///
/// Without this, `rm -rf ~/../..` would walk straight past the protected-path
/// check. Note this is intentionally *not* symlink-aware; see the crate docs on
/// defense in depth.
fn normalize(path: &Path) -> PathBuf {
    // Windows canonicalize returns extended-length paths. Compare those with
    // ordinary drive/UNC spellings under the same protected-target policy.
    let text = path.to_string_lossy();
    let ordinary;
    let path = if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        ordinary = PathBuf::from(format!(r"\\{unc}"));
        ordinary.as_path()
    } else if let Some(local) = text
        .strip_prefix(r"\\?\")
        .or_else(|| text.strip_prefix("//?/"))
    {
        ordinary = PathBuf::from(local);
        ordinary.as_path()
    } else {
        path
    };
    let path_text = path.to_string_lossy();
    let windows_path;
    let path = if has_windows_drive_prefix(&path_text) {
        windows_path = PathBuf::from(path_text.replace('\\', "/"));
        windows_path.as_path()
    } else {
        path
    };
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        return PathBuf::from("/");
    }
    out
}

fn has_windows_drive_prefix(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Reduce a path to a canonical, comparable, lowercase form.
///
/// Three separate problems are solved here:
/// * **Separator** — `C:\Windows` and `C:/Windows` must compare equal.
/// * **Case** — Windows and macOS filesystems are case-insensitive, so
///   `C:/windows` and `C:/Windows` are the same directory.
/// * **Drive-letter mounting** — Git Bash, MSYS and WSL-style shells address
///   the system drive as `/c/...`. Without mapping that onto `c:/...`, the
///   protected-path list never matches and `rm -rf /c/Users/<me>` is allowed
///   on the one platform where it deletes the whole home directory.
fn normalize_for_compare(path: &Path) -> String {
    let mut s = path.to_string_lossy().replace('\\', "/");
    while s.contains("//") {
        s = s.replace("//", "/");
    }
    // `normalize()` on Unix drops the trailing slash from `/c/`, leaving the
    // two-character spelling `/c`. Recover the Git Bash drive-root alias
    // before the general `/c/...` conversion below so `rm -rf /c/` receives
    // the same protection as `rm -rf /c/Users/...`.
    if s.len() == 2 && s.as_bytes()[0] == b'/' && s.as_bytes()[1].is_ascii_alphabetic() {
        s = format!("{}:/", &s[1..2]);
    }
    // `/c/Users/...` -> `c:/Users/...`
    if s.len() >= 3 {
        let bytes = s.as_bytes();
        if bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b'/' {
            s = format!("{}:{}", &s[1..2], &s[2..]);
        }
    }
    if s.len() == 2 && s.ends_with(':') {
        // Bare drive root: `c:` -> `c:/`
        s.push('/');
    }
    // Strip a trailing slash so `c:/windows/` == `c:/windows`, but keep `c:/`.
    if s.len() > 3 && s.ends_with('/') {
        while s.len() > 3 && s.ends_with('/') {
            s.pop();
        }
    }
    s.to_lowercase()
}

/// Whether `path` is equal to, or inside, the protected entry `prefix`
/// (compared via [`normalize_for_compare`]).
fn matches_protected(path: &str, prefix: &str) -> bool {
    let prefix = normalize_for_compare(Path::new(prefix));
    path == prefix || path.starts_with(&format!("{prefix}/"))
}

/// File name of the operator engagement grant. Kept in sync with
/// `engagement_grant::GRANT_FILE_NAME`; duplicated here so this module —
/// the one every agent tool layer already consults for path policy — can
/// recognise the file without depending on the grant machinery.
pub const ENGAGEMENT_GRANT_FILE_NAME: &str = "engagement.token";

/// File name of the operator submission-decision record. Kept in
/// sync with `operator_handoff::DECISION_FILE_NAME`. It gets the
/// grant file's protection for the same reason: whoever can write it
/// can approve their own submission, so agent tools must neither
/// read nor write it; only the operator CLI records a decision.
pub const OPERATOR_DECISION_FILE_NAME: &str = "operator-decision.json";

/// Operator-authority files in the Alphacode home: the engagement
/// grant and the submission-decision record. Both are refused to
/// agent tools in any spelling.
pub const OPERATOR_AUTHORITY_FILE_NAMES: &[&str] =
    &[ENGAGEMENT_GRANT_FILE_NAME, OPERATOR_DECISION_FILE_NAME];

/// Trust-store files in the Alphacode home: configuration whose hooks
/// execute and hot-reload (`config.toml`), trusted auto-connect MCP
/// servers (`mcp.json`), and paired-device token hashes
/// (`devices.json`). One agent write to any of them is persistence in
/// later sessions, so in hunt mode (an engagement scope installed,
/// where target content can steer the model) they get the grant
/// file's guard. Outside hunt mode they stay ordinary editable
/// config: helping the operator edit their own setup is legitimate
/// coding-session work, and the operator's own channels never pass
/// through agent tools either way.
pub const TRUST_STORE_FILE_NAMES: &[&str] = &["config.toml", "mcp.json", "devices.json"];

/// Parent-directory spellings that mark a path as living in the Alphacode
/// home, however the shell or tool call spelled it. The environment forms
/// matter because `$ALPHACODE_HOME/engagement.token` names the grant just
/// as surely as `~/.alphacode/engagement.token` does, while its parent
/// component is not `.alphacode`.
const ENGAGEMENT_GRANT_PARENT_SPELLINGS: &[&str] = &[
    ".alphacode",
    "$alphacode_home",
    "${alphacode_home}",
    "%alphacode_home%",
    "$env:alphacode_home",
];

/// Lowercase path components with `.` dropped and `..` resolved lexically,
/// splitting on both separators so a Windows spelling is recognised on a
/// POSIX host and vice versa. Lexical only: symlink resolution is the
/// caller's job (the file tools canonicalize before asking), and the
/// canonical comparison in [`is_engagement_grant_path`] covers callers
/// that did not.
fn normalized_components(path: &Path) -> Vec<String> {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut out: Vec<String> = Vec::new();
    for component in text.split('/') {
        match component {
            "" | "." => {}
            ".." => match out.last().map(String::as_str) {
                // A leading `..` (or one after another) cannot be resolved
                // lexically; keep it so the suffix comparison still sees
                // the real parent.
                None | Some("..") => out.push("..".to_string()),
                Some(_) => {
                    out.pop();
                }
            },
            other => out.push(other.to_ascii_lowercase()),
        }
    }
    out
}

/// Directories that may hold the engagement grant on this machine: the
/// resolved Alphacode home (which already honours `ALPHACODE_HOME`) and
/// the raw environment value, in case it is relative and the resolved
/// form therefore compares differently.
fn engagement_grant_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(dir) = crate::storage::alphacode_dir() {
        dirs.push(dir);
    }
    if let Some(dir) = std::env::var_os("ALPHACODE_HOME").filter(|v| !v.is_empty()) {
        dirs.push(PathBuf::from(dir));
    }
    dirs
}

/// Whether `path` is the operator engagement grant file
/// (`engagement.token` in the Alphacode home).
///
/// This file is the operator-authorization channel for bug-bounty scope:
/// whoever can read it can present its token to `investigation
/// action=authorize`, and whoever can write it can mint a grant for any
/// scope. It therefore gets stronger protection than the rest of
/// `~/.alphacode`, whose individual files are legitimately edited: agent
/// tools must neither read nor write it, in any spelling. The operator's
/// own CLI (`alphacode bugbounty --print-token` run in their terminal)
/// does not pass through the agent tool layer and is unaffected.
///
/// Matched by canonicalized suffix: the file name must be exactly
/// `engagement.token` and its parent must be an Alphacode home spelling
/// (`.alphacode`, `$ALPHACODE_HOME`, …) or the resolved Alphacode home
/// directory itself (which may have any name when `ALPHACODE_HOME` points
/// elsewhere). A project fixture that merely shares the file name
/// (`fixtures/engagement.token`) is not the grant and stays accessible.
/// Case is folded because Windows and macOS filesystems are
/// case-insensitive; on Linux the fold can only over-deny a differently
/// cased sibling inside `.alphacode`, which is the safe direction.
pub fn is_engagement_grant_path(path: &Path) -> bool {
    is_alphacode_home_file(path, OPERATOR_AUTHORITY_FILE_NAMES)
}

/// Whether `path` is one of the Alphacode-home trust stores
/// ([`TRUST_STORE_FILE_NAMES`]), in any spelling. Same recognition
/// rules as [`is_engagement_grant_path`]: a same-named project file
/// (`./config.toml`, `fixtures/mcp.json`) is not a trust store.
pub fn is_trust_store_path(path: &Path) -> bool {
    is_alphacode_home_file(path, TRUST_STORE_FILE_NAMES)
}

fn is_alphacode_home_file(path: &Path, file_names: &[&str]) -> bool {
    let components = normalized_components(path);
    let Some((file_name, parent)) = components.split_last() else {
        return false;
    };
    if !file_names.contains(&file_name.as_str()) {
        return false;
    }
    if parent
        .last()
        .is_some_and(|dir| ENGAGEMENT_GRANT_PARENT_SPELLINGS.contains(&dir.as_str()))
    {
        return true;
    }
    // `ALPHACODE_HOME` may point at a directory with no `.alphacode`
    // component at all; compare against the resolved grant location,
    // lexically and (when both sides exist) canonically, so a symlink
    // alias of the grant file is recognised too.
    let canonical = path.canonicalize().ok();
    engagement_grant_dirs().iter().any(|dir| {
        let candidate = dir.join(file_name);
        normalized_components(&candidate) == components
            || canonical.as_ref().is_some_and(|real| {
                normalized_components(real) == normalized_components(&candidate)
                    || candidate
                        .canonicalize()
                        .is_ok_and(|real_candidate| *real == real_candidate)
            })
    })
}

/// Whether `path` is the Alphacode home directory itself. Searching or
/// listing it recursively would surface the grant file's contents, so
/// search-root arguments are held to the same rule as the file.
pub fn is_engagement_grant_dir(path: &Path) -> bool {
    let components = normalized_components(path);
    if components
        .last()
        .is_some_and(|dir| ENGAGEMENT_GRANT_PARENT_SPELLINGS.contains(&dir.as_str()))
    {
        return true;
    }
    let canonical = path.canonicalize().ok();
    engagement_grant_dirs().iter().any(|dir| {
        normalized_components(dir) == components
            || canonical.as_ref().is_some_and(|real| {
                normalized_components(real) == normalized_components(dir)
                    || dir.canonicalize().is_ok_and(|real_dir| *real == real_dir)
            })
    })
}

/// Whether `path` is inside the engagement-state directory
/// (`<alphacode-home>/engagements/…`, including the directory itself and
/// `.bak` siblings).
///
/// Engagement state persists operator session/identity headers — live
/// credentials for the target under test. A prompt-injected model reading
/// its own engagement file exfiltrates them, and writing it forges
/// investigation state, so agent tools refuse the whole directory the
/// same way they refuse the grant file. The runtime itself does not pass
/// through the agent tool layer and is unaffected. A project directory
/// merely named `engagements` is not matched: the parent must be an
/// Alphacode-home spelling or the resolved Alphacode home.
pub fn is_engagement_state_path(path: &Path) -> bool {
    let components = normalized_components(path);
    // Suffix form: <home-spelling>/engagements[/...]
    for (idx, component) in components.iter().enumerate() {
        if component == "engagements"
            && idx > 0
            && ENGAGEMENT_GRANT_PARENT_SPELLINGS.contains(&components[idx - 1].as_str())
        {
            return true;
        }
    }
    // Resolved-home form: ALPHACODE_HOME may have any name.
    let canonical = path.canonicalize().ok();
    engagement_grant_dirs().iter().any(|dir| {
        let state_dir = dir.join("engagements");
        let state_components = normalized_components(&state_dir);
        components.starts_with(&state_components)
            || canonical.as_ref().is_some_and(|real| {
                normalized_components(real).starts_with(&state_components)
                    || state_dir.canonicalize().is_ok_and(|real_dir| {
                        normalized_components(real).starts_with(&normalized_components(&real_dir))
                    })
            })
    })
}

/// Simple `*`/`?` glob match, for recognising shell spellings that could
/// expand to the grant file (`~/.alphacode/eng*.token`). Case-insensitive,
/// like the path comparison above.
fn glob_matches(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    // Classic two-pointer wildcard match with backtracking to the last `*`.
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star, mut star_text) = (None::<usize>, 0usize);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p].eq_ignore_ascii_case(&text[t])) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            star_text = t;
            p += 1;
        } else if let Some(star_at) = star {
            p = star_at + 1;
            star_text += 1;
            t = star_text;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

/// Whether one shell word names the engagement grant file, including the
/// spellings a command line produces around a path: an assignment or
/// `--flag=` value, a redirect glued to its target, trailing shell
/// punctuation, and a glob in the final component that could expand to
/// the grant. Used by the command-risk scan; the file tools ask
/// [`is_engagement_grant_path`] about the resolved path instead.
pub fn shell_word_names_engagement_grant(word: &str) -> bool {
    if shell_word_names_alphacode_home_file(word, OPERATOR_AUTHORITY_FILE_NAMES) {
        return true;
    }
    // Engagement state (`<home>/engagements/…`) holds operator
    // session/identity headers; a shell word naming it — including
    // `f=…`/`--output=…` value forms and a glob over the directory —
    // gets the same catastrophic refusal as the grant file.
    let value = match word.split_once('=') {
        Some((name, rest))
            if !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')) =>
        {
            rest
        }
        _ => word,
    };
    let trimmed = value
        .trim_start_matches(['>', '<'])
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start_matches(['>', '<'])
        .trim_end_matches([')', ';', ',', '&', '|']);
    if is_engagement_state_path(Path::new(trimmed)) {
        return true;
    }
    // Glob inside the state dir: `cat ~/.alphacode/engagements/*.json`.
    let components = normalized_components(Path::new(trimmed));
    components.windows(3).any(|window| {
        ENGAGEMENT_GRANT_PARENT_SPELLINGS.contains(&window[0].as_str())
            && window[1] == "engagements"
            && window[2].contains(['*', '?'])
    })
}

/// Whether one shell word names an Alphacode-home trust store
/// ([`TRUST_STORE_FILE_NAMES`]), with the same spelling rules as
/// [`shell_word_names_engagement_grant`].
pub fn shell_word_names_trust_store(word: &str) -> bool {
    shell_word_names_alphacode_home_file(word, TRUST_STORE_FILE_NAMES)
}

fn shell_word_names_alphacode_home_file(word: &str, file_names: &[&str]) -> bool {
    // `f=~/.alphacode/engagement.token`, `--output=~/.alphacode/...`:
    // the path is the value after the first `=`.
    let value = match word.split_once('=') {
        Some((name, rest))
            if !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')) =>
        {
            rest
        }
        _ => word,
    };
    let trimmed = value
        .trim_start_matches(['>', '<'])
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start_matches(['>', '<'])
        .trim_end_matches([')', ';', ',', '&', '|']);
    if is_alphacode_home_file(Path::new(trimmed), file_names) {
        return true;
    }
    // Glob final component under an Alphacode home spelling or the
    // resolved home: `cat ~/.alphacode/*.token` reads the grant without
    // ever naming it.
    let components = normalized_components(Path::new(trimmed));
    let Some((file_name, parent)) = components.split_last() else {
        return false;
    };
    if !file_name.contains(['*', '?'])
        || !file_names.iter().any(|name| glob_matches(file_name, name))
    {
        return false;
    }
    parent
        .last()
        .is_some_and(|dir| ENGAGEMENT_GRANT_PARENT_SPELLINGS.contains(&dir.as_str()))
        || engagement_grant_dirs()
            .iter()
            .any(|dir| normalized_components(dir) == parent)
}

/// Whether destroying this path is categorically unacceptable.
///
/// Exposed separately because this is the single most important predicate in
/// the crate and deserves to be testable in isolation.
pub fn is_catastrophic_target(path: &Path, ctx: &RiskContext) -> bool {
    let path = normalize(path);

    // The three standard device sinks are ordinary, disposable write targets
    // that appear in routine commands. They must be exempted *before* the
    // recursive `/dev` rule below, which would otherwise swallow them and deny
    // every `cmd > /dev/null`.
    if is_safe_device_sink(&path) {
        return false;
    }

    // Windows system roots. Checked with normalized comparison so every
    // spelling of the same directory is caught.
    let comparable = normalize_for_compare(&path);

    // Is the target the working directory, or inside it? Used only to scope the
    // `C:\Users` exemption below.
    let inside_working_dir = ctx.working_dir.as_ref().is_some_and(|dir| {
        let cwd = normalize_for_compare(&normalize(dir));
        comparable == cwd || comparable.starts_with(&format!("{cwd}/"))
    });
    // Own-home subpaths fall through to the home-specific rules below, which
    // distinguish the home root / credential stores / exact protected roots
    // (catastrophic) from ordinary files inside home (not catastrophic here).
    let inside_own_home = ctx.home_dir.as_ref().is_some_and(|home| {
        let home = normalize_for_compare(&normalize(home));
        comparable == home || comparable.starts_with(&format!("{home}/"))
    });

    if PROTECTED_WINDOWS_PATHS
        .iter()
        .any(|p| matches_protected(&comparable, p))
        || (matches_protected(&comparable, WINDOWS_USERS_ROOT)
            && !inside_working_dir
            && !inside_own_home)
    {
        return true;
    }
    // The same system roots on every other drive; see `is_windows_system_root`.
    if is_windows_system_root(&comparable) {
        return true;
    }
    if WINDOWS_PATHS_PROTECTED_RECURSIVELY
        .iter()
        .any(|p| matches_protected(&comparable, p))
    {
        return true;
    }

    // Exact system roots, plus anything inside the ones whose contents are as
    // unrecoverable as the directory itself (`/etc/passwd`). `/home` and
    // `/Users` are deliberately not recursive: a user's own project lives
    // under them, and the home directory itself is handled below.
    if PROTECTED_SYSTEM_PATHS.iter().any(|p| path == Path::new(p)) {
        return true;
    }
    if SYSTEM_PATHS_PROTECTED_RECURSIVELY
        .iter()
        .any(|p| path.starts_with(p))
    {
        return true;
    }

    let Some(home) = &ctx.home_dir else {
        return false;
    };
    let home = normalize(home);

    // The home directory itself.
    if path == home {
        return true;
    }
    // Credential stores, including anything inside them.
    if PROTECTED_CREDENTIAL_SUBPATHS
        .iter()
        .any(|sub| path.starts_with(home.join(sub)))
    {
        return true;
    }
    // Config and document roots, but not their individual files.
    PROTECTED_HOME_SUBPATHS
        .iter()
        .any(|sub| path == home.join(sub))
}

/// Classify one resolved target, returning a finding when it is notable.
pub fn classify_target(
    expanded: &Path,
    raw: &str,
    recursive: bool,
    ctx: &RiskContext,
) -> Option<RiskFinding> {
    // The three device sinks are checked against the *raw* text, before
    // expansion. `expand` rewrites a POSIX-looking `/dev/null` into a Windows
    // path (`C:\dev\null`), so the exemption below — which compares against
    // `/dev/null` — was unreachable on Windows. Every `cmd 2>/dev/null` was
    // therefore graded as a write to a path outside the working directory.
    if is_safe_device_sink_looking_at_raw(raw) {
        return None;
    }

    // Glob and variable expansion we did not perform: we cannot know the
    // footprint, so escalate rather than guess.
    if raw.contains('*') || raw.contains('?') {
        // A glob can only match entries *inside* its parent, so a glob that
        // lands on or inside a protected directory destroys it: `/etc/*`,
        // `~/.ssh/*` and `~/.ssh/id_*` are all catastrophic, which is why the
        // glob's own resolved path is checked as well as its parent. (Checking
        // only the parent is what let `rm -rf ~/.ssh/id_*` fall through to the
        // Confirm tier, and Confirm is allowed to run.)
        //
        // The parent only counts when it is a real directory *outside* the
        // working directory. Both conditions are load-bearing:
        //
        // * Real. With no directory part and no working directory to resolve
        //   it against, `Path::parent()` returns an empty path, and
        //   `normalize()` turns that into `/` — the protected system root — so
        //   every bare glob read as catastrophic.
        // * Outside. A glob in the working directory has exactly the blast
        //   radius of the concrete path beside it, which this same function
        //   already grades as routine (`recursive delete inside the working
        //   directory` → Low). Treating the parent as protected instead denied
        //   ordinary work whenever a session was started in the home
        //   directory: there the working directory *is* `$HOME`, so every
        //   relative target resolved to a parent of `path == home`.
        if is_catastrophic_target(expanded, ctx)
            || expanded.parent().is_some_and(|parent_of_glob| {
                !parent_of_glob.as_os_str().is_empty()
                    && !is_inside_working_dir(parent_of_glob, ctx)
                    && is_catastrophic_target(parent_of_glob, ctx)
            })
        {
            return Some(RiskFinding {
                level: RiskLevel::Catastrophic,
                reason: "would destroy the contents of a protected directory".to_string(),
                target: Some(raw.to_string()),
            });
        }
        // Everything below a *working-directory* parent is already inside the
        // session's own blast radius. A glob there has exactly the blast radius of
        // the concrete path beside it, which this same function grades as routine
        // (`recursive delete inside the working directory` -> Low). The glob
        // branch used to escalate first with a concrete target, so `rm -rf
        // build/*`, `rm -rf target/debug/*` and `rm -f src/*.bak` were held for a
        // justification -- a false positive on the most routine cleanup an agent
        // performs, and one a user could not clear without re-issuing the command
        // with a paragraph of text.
        //
        // The level stays `Confirm` (an unenumerated wildcard is still worth
        // surfacing as a recorded verdict), but an in-tree finding carries **no
        // concrete target**. Stage 2 holds only `Confirm` findings that name one
        // (`gate.rs`), so an in-tree glob is surfaced without blocking. Protected
        // directories and globs whose parent is outside the working directory keep
        // their concrete target and are still held.
        let glob_parent_inside_working_dir = expanded
            .parent()
            .is_some_and(|parent_of_glob| is_inside_working_dir(parent_of_glob, ctx));
        // A glob under a disposable root (temp or the tool scratch dir) has
        // the same bounded blast radius as one inside the working directory:
        // `$ALPHACODE_SCRATCH_DIR/*.log` can only match scratch files. It
        // gets the same no-concrete-target treatment, or every scratch
        // cleanup with a wildcard was held for justification.
        let glob_parent_disposable = expanded.parent().is_some_and(is_disposable_path);
        let glob_parent_routine = glob_parent_inside_working_dir || glob_parent_disposable;
        return Some(RiskFinding {
            level: RiskLevel::Confirm,
            reason: if glob_parent_routine {
                "target contains a glob inside the working directory or a \
                 disposable directory, so the exact set of affected files is \
                 not known before execution (routine, bounded)"
                    .to_string()
            } else {
                "target contains a glob, so the exact set of affected files \
                 is not known before execution"
                    .to_string()
            },
            target: if glob_parent_routine {
                None
            } else {
                Some(raw.to_string())
            },
        });
    }

    // Check the resolved path first: `$HOME` expands to a protected path and
    // must be denied outright, not merely queried. Only genuinely unresolvable
    // substitutions fall through to the Confirm tier below.
    if is_catastrophic_target(expanded, ctx) {
        return Some(RiskFinding {
            level: RiskLevel::Catastrophic,
            reason: "targets a protected system or home path that must never be \
                     destroyed"
                .to_string(),
            target: Some(expanded.display().to_string()),
        });
    }

    // `%` is cmd.exe's expansion sigil and must be caught here, or
    // `rm -rf %USERPROFILE%` looks like an ordinary relative filename: it
    // expands to `<cwd>\%USERPROFILE%`, sits inside the working directory, and
    // was classified `Low` and allowed — while the shell deleted the home
    // directory. The finding it produced also named a path that was never
    // touched, so the report was affirmatively wrong, not merely unhelpful.
    //
    // Only *unresolved* substitutions escalate: the spellings [`expand`]
    // resolves (home family, `$TMPDIR`, `$ALPHACODE_SCRATCH_DIR`) have a
    // known value and were graded on their merits above.
    if has_unresolved_substitution(raw) {
        // A substitution confined to the final component leaves the
        // directory fully literal, and the directory was already
        // graded on its merits: the catastrophic check on the resolved
        // path runs before this branch, so a protected directory still
        // denies outright. When the literal directory is inside the
        // working directory or a disposable directory, the blast
        // radius is one file in a known place — the same bounded shape
        // as the in-tree glob above — so the finding stays at Confirm
        // tier *without* a concrete target, which stage 2 surfaces
        // without holding. (Held non-interactively, the concrete-target
        // form cost a real hunt its recon writes: a `curl -D` into the
        // session's own `.alphacode/recon/` was held as destruction
        // because a `$(date +%s)` in the file name made the whole path
        // "computed at runtime".) A substitution in a directory
        // component, or a literal directory anywhere else, keeps the
        // concrete target and the hold, unchanged.
        if let Some(directory) = literal_directory_before_substitution(expanded)
            && !is_catastrophic_target(&directory, ctx)
            && (is_inside_working_dir(&directory, ctx) || is_disposable_path(&directory))
        {
            return Some(RiskFinding {
                level: RiskLevel::Confirm,
                reason: "only the final component of the target is computed at \
                         runtime; its directory is inside the working directory \
                         or a disposable directory, so the blast radius is \
                         bounded"
                    .to_string(),
                target: None,
            });
        }
        return Some(RiskFinding {
            level: RiskLevel::Confirm,
            reason: "target is computed at runtime (variable or command \
                     substitution), so its value cannot be checked in advance"
                .to_string(),
            target: Some(raw.to_string()),
        });
    }

    // Raw device nodes are never a safe write target, with the exception of the
    // three standard sinks: `cmd > /dev/null` is routine and must not cost a
    // reflection turn.
    if expanded.starts_with("/dev") {
        if is_safe_device_sink(expanded) {
            return None;
        }
        return Some(RiskFinding {
            level: RiskLevel::Catastrophic,
            reason: "writes directly to a device node, which can destroy a \
                     filesystem or disk"
                .to_string(),
            target: Some(expanded.display().to_string()),
        });
    }

    let inside_cwd = ctx
        .working_dir
        .as_ref()
        .is_some_and(|cwd| expanded.starts_with(normalize(cwd)));

    if inside_cwd {
        // The routine case: an agent tidying up its own workspace.
        return recursive.then(|| RiskFinding {
            level: RiskLevel::Low,
            reason: "recursive delete inside the working directory".to_string(),
            target: Some(expanded.display().to_string()),
        });
    }

    if is_disposable_path(expanded) {
        return None;
    }

    Some(RiskFinding {
        level: RiskLevel::Confirm,
        reason: "targets a path outside the working directory".to_string(),
        target: Some(expanded.display().to_string()),
    })
}

/// The device pseudo-files that are safe to write to. Matched exactly, so a
/// real device like `/dev/sda` — or a lookalike such as `/dev/nullX` — is not
/// covered by the exemption.
fn is_safe_device_sink(path: &Path) -> bool {
    ["/dev/null", "/dev/stdout", "/dev/stderr"]
        .iter()
        .any(|safe| path == Path::new(safe))
}

/// Temp directories are conventionally disposable, so deleting inside them is
/// not worth a reflection turn.
///
/// The Windows locations are read from the environment rather than hardcoded,
/// and that is load-bearing: `%TEMP%` on a default install is
/// `C:\Users\<name>\AppData\Local\Temp`, which sits under the catastrophic
/// `c:/users` prefix. Without these entries every scratch write an agent makes
/// on Windows — a build log, captured output, a test fixture — was graded
/// Catastrophic and refused. Because the catastrophic tier is absolute, that
/// false positive is unrecoverable for the agent rather than merely annoying.
fn temp_paths() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = ["/tmp", "/var/tmp", "/private/tmp"]
        .iter()
        .map(PathBuf::from)
        .collect();
    for var in ["TEMP", "TMP", "TMPDIR"] {
        if let Some(value) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            let path = PathBuf::from(value);
            if acceptable_temp_root(&path) {
                roots.push(path);
            }
        }
    }
    roots
}

/// A temp root must be a real, non-trivial directory.
///
/// This is a security boundary, not tidiness: the temp exemption in
/// [`is_catastrophic_target`] returns early, so a `TMPDIR=/` (or `C:\`, or
/// `/etc`) in the environment would otherwise disable the absolute deny for the
/// whole filesystem. Require at least two path components and reject any
/// directory that is itself on a protected list.
fn acceptable_temp_root(path: &Path) -> bool {
    let normalized = normalize(path);
    let comparable = normalize_for_compare(&normalized);

    // The well-known POSIX temp roots are accepted first, because `/var/tmp`
    // lives under the protected `/var` tree and the general guard below would
    // otherwise reject the directory this exemption exists for.
    const CANONICAL_TEMP: &[&str] = &["/tmp", "/var/tmp", "/private/tmp"];
    if CANONICAL_TEMP
        .iter()
        .any(|root| matches_protected(&comparable, root))
    {
        return true;
    }

    // Only a filesystem root is rejected by depth alone: `/etc` and `/usr` both
    // have a single component, and the tree guard below is what rejects them.
    let depth = normalized
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .count();
    if depth == 0 {
        return false;
    }

    // System trees are never disposable, at any depth. `/etc/temp` and
    // `C:\Windows\Temp` are privileged locations, not scratch space.
    const FORBIDDEN_TREES: &[&str] = &[
        "/etc",
        // Canonical macOS spelling of /etc. /private/var is absent on
        // purpose: the macOS per-user temp root is /private/var/folders/...
        "/private/etc",
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/lib64",
        "/boot",
        "/dev",
        "/proc",
        "/sys",
        "/root",
        "/var",
        "/system",
        "/library",
        "c:/windows",
        "c:/program files",
        "c:/program files (x86)",
        "c:/programdata",
    ];
    if FORBIDDEN_TREES
        .iter()
        .any(|tree| matches_protected(&comparable, tree))
    {
        return false;
    }

    // Bare Windows drive roots (e.g., `c:/`, `d:/`) are never valid temp roots.
    // They represent the entire filesystem and would disable protection.
    if comparable.len() == 3 && comparable.ends_with(":/") {
        return false;
    }

    // A user's *home* directory is protected, but a scratch directory deeper
    // inside it is not: `~/.cache/tmp` is a legitimate TMPDIR, while `~` itself
    // is the directory whose deletion the catastrophic tier exists to prevent.
    // Accepting the account root here would disable that protection outright.
    const USER_ROOTS: &[&str] = &["/home", "/users", "c:/users"];
    for root in USER_ROOTS {
        let root = normalize_for_compare(Path::new(root));
        if comparable == root {
            return false;
        }
        if let Some(tail) = comparable.strip_prefix(&format!("{root}/")) {
            let remaining_levels = tail.split('/').filter(|part| !part.is_empty()).count();
            if remaining_levels <= 1 {
                return false;
            }
        }
    }

    true
}

pub fn is_temp_path(path: &Path) -> bool {
    let candidate = normalize(path);
    temp_paths().iter().any(|root| {
        let root = normalize(root);
        candidate == root || candidate.starts_with(&root)
    })
}

/// Whether `path` sits in a directory whose contents are disposable by
/// construction: a system temp root ([`is_temp_path`]) or the tool scratch
/// directory.
///
/// The scratch root is honoured only after the same validation temp roots
/// get ([`acceptable_temp_root`]): the exemption returns early in
/// classification, so an environment claiming the scratch dir is `/` or a
/// system tree must not disarm anything. The catastrophic checks always run
/// before this exemption is consulted, so a protected path that somehow
/// sits under a claimed scratch root is still denied.
///
/// This exemption is what the bash tool's own guidance requires to be true:
/// it tells the model to put large temporary files under
/// `$ALPHACODE_SCRATCH_DIR` and the shells it spawns get `TMPDIR` set to
/// that directory — grading scratch cleanups as outside-the-workspace
/// destruction held the documented workflow for justification on every use.
pub fn is_disposable_path(path: &Path) -> bool {
    if is_temp_path(path) {
        return true;
    }
    let Some(scratch) = scratch_dir_candidate() else {
        return false;
    };
    if !acceptable_temp_root(&scratch) {
        return false;
    }
    let candidate = normalize(path);
    let root = normalize(&scratch);
    candidate == root || candidate.starts_with(&root)
}

/// Test hook for the temp-root predicate, which is otherwise private.
#[cfg(test)]
fn acceptable_temp_root_for_test(path: &Path) -> bool {
    acceptable_temp_root(path)
}

#[cfg(test)]
#[path = "paths_tests.rs"]
mod paths_tests;
