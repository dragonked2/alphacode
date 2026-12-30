//! Deterministic risk classification for shell commands.
//!
//! # Why this exists
//!
//! alphacode executes `bash` tool calls with no gate of its own: the only check in
//! `ToolRegistry::execute` is an opt-in external `pre_tool` hook, which is off
//! by default. A model that decides to run `rm -rf ~` is obeyed immediately.
//! That is issue #604, where a user lost their home directory.
//!
//! # Design
//!
//! This crate is **stage 1** of a two-stage cascade: a cheap, deterministic,
//! high-recall filter. It never calls a model and never touches the network, so
//! it costs nothing on the overwhelmingly common safe path. Stage 2 (the
//! reflection gate) only runs when this returns something other than
//! [`RiskLevel::Safe`].
//!
//! Two deliberate choices:
//!
//! 1. **Classify by blast radius, not by command name.** A denylist of
//!    `rm -rf` misses `find -delete`, `shred`, `truncate`, `dd`, and `>file`.
//!    We ask "what would this destroy, and can it be undone" instead.
//! 2. **Bias hard toward recall.** A false positive costs one reflection turn.
//!    A false negative costs a home directory. When parsing is ambiguous we
//!    escalate rather than allow.
//!
//! # Honest limitations
//!
//! This is defense in depth, not a sandbox. A determined or unlucky
//! `sh -c "$(printf ...)"` can defeat any static parser, which is exactly why
//! [`RiskLevel::Confirm`] is a reflection prompt rather than a hard block, and
//! why the catastrophic tier is a small, absolute, path-based deny that does
//! not depend on parsing the command correctly.

mod gate;
mod hardening;
mod paths;
mod shell_url_safety;
mod tokenize;

// `paths_tests` / `tokenize_tests` are attached to their own modules (they use
// `super::` to reach private helpers), so they are not registered here.
#[cfg(test)]
#[path = "bypass_tests.rs"]
mod bypass_tests;
// The other half of the contract: a gate that denies ordinary work is as broken
// as one that admits destructive work, and a `Catastrophic` verdict cannot be
// justified past.
#[cfg(test)]
#[path = "false_positive_tests.rs"]
mod false_positive_tests;
// End-to-end gate outcomes (runs / held / denied) on realistic command
// lines, including the scratch-dir workflow the bash tool prescribes.
#[cfg(test)]
#[path = "depth_tests.rs"]
mod depth_tests;
#[cfg(test)]
#[path = "gate_corpus_tests.rs"]
mod gate_corpus_tests;

pub use gate::{
    ALLOW_DESTRUCTIVE_CONFIRM_ENV, ALLOW_HUNT_HARDENING_ENV, GateOutcome, Justification, gate,
    gate_with_headless_opt_in, gate_with_preauthorization,
};
pub use hardening::assess_hardening;
pub use paths::{
    ProtectedPaths, is_catastrophic_target, is_engagement_grant_dir, is_engagement_grant_path,
    is_engagement_state_path, is_trust_store_path, shell_word_names_trust_store,
};
#[allow(unused_imports)]
pub use shell_url_safety::{
    ShellUrlSafety, quote_curl_query_url, scan_for_shell_url_issues,
    scan_for_shell_url_issues_with_cmd_fallback,
};
pub use tokenize::{Token, split_segments, tokenize};

/// How dangerous a command looks, and therefore how much scrutiny it earns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RiskLevel {
    /// No destructive potential detected. Run immediately, no overhead.
    Safe,
    /// Destructive but bounded (inside the working directory, recoverable via
    /// git, or under a temp dir). Run, but record it.
    Low,
    /// Irreversible and reaches outside the working directory. The execution
    /// gate allows it; callers can use this classification to prompt reflection.
    Confirm,
    /// Would destroy the user's home, root, or credentials. Never runs, and no
    /// amount of model justification can unlock it.
    Catastrophic,
}

impl RiskLevel {
    /// Whether execution may proceed without a reflection turn.
    pub fn runs_immediately(self) -> bool {
        matches!(self, RiskLevel::Safe | RiskLevel::Low)
    }

    /// Whether any confirmation could ever unlock this.
    pub fn is_absolute_deny(self) -> bool {
        matches!(self, RiskLevel::Catastrophic)
    }
}

/// A specific reason a command was flagged, used to explain the refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiskFinding {
    pub level: RiskLevel,
    /// Human-readable explanation, shown to the model verbatim.
    pub reason: String,
    /// The concrete path or argument that triggered this, when there is one.
    pub target: Option<String>,
}

/// The full verdict for one command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiskAssessment {
    pub level: RiskLevel,
    pub findings: Vec<RiskFinding>,
}

impl RiskAssessment {
    fn safe() -> Self {
        Self {
            level: RiskLevel::Safe,
            findings: Vec::new(),
        }
    }

    fn from_findings(findings: Vec<RiskFinding>) -> Self {
        let level = findings
            .iter()
            .map(|f| f.level)
            .max()
            .unwrap_or(RiskLevel::Safe);
        Self { level, findings }
    }

    /// The refusal text shown to the model, phrased to force a comparison
    /// against what the user actually asked for rather than a yes/no reflex.
    pub fn explanation(&self) -> String {
        let mut out = String::new();
        for finding in &self.findings {
            out.push_str("- ");
            out.push_str(&finding.reason);
            if let Some(target) = &finding.target {
                out.push_str(&format!(" (target: {target})"));
            }
            out.push('\n');
        }
        out
    }
}

/// Context needed to judge blast radius. Supplied by the caller because this
/// crate deliberately does no I/O of its own beyond path inspection.
#[derive(Debug, Clone, Default)]
pub struct RiskContext {
    /// The tool call's working directory, if any. This is the *session's*
    /// directory: the yardstick every "inside/outside the working directory"
    /// judgement uses, and it never moves during a single assessment.
    pub working_dir: Option<std::path::PathBuf>,
    /// The user's home directory.
    pub home_dir: Option<std::path::PathBuf>,
    /// The directory relative paths currently resolve against, when a
    /// `cd` segment earlier in the same command moved the shell. Kept
    /// separate from `working_dir` on purpose: `cd ~/other && rm -rf build`
    /// *resolves* `build` inside `~/other`, but the delete is still outside
    /// the session's working directory and must grade that way. Set only by
    /// [`assess`]'s segment walk; callers leave it `None`.
    pub resolution_dir: Option<std::path::PathBuf>,
    /// Hunt/engagement mode: the session is working against a target
    /// whose content is attacker-controlled — an installed session
    /// scope policy, or an active engagement/hunt context even
    /// without a scope grant. Enables the H1-H6 hardening rules in
    /// [`hardening`] (download-to-file, clone, package install,
    /// pipe-to-shell, key access, decoy-artifact execution). Default
    /// `false`: normal development workflows are never graded by
    /// those rules. Set by the bash tool from the session's scope /
    /// engagement state; other callers leave it `false`.
    pub hunt_mode: bool,
}

impl RiskContext {
    pub fn from_env(working_dir: Option<std::path::PathBuf>) -> Self {
        Self {
            working_dir,
            home_dir: dirs_home(),
            resolution_dir: None,
            hunt_mode: false,
        }
    }
}

/// Resolve the user's home directory.
///
/// `$HOME` wins when set so a caller can override it (and so the Unix shell's
/// own notion of `~` is honoured), but it must not be the only source: on
/// Windows `HOME` is normally unset and the home directory lives in
/// `USERPROFILE`. Falling through to `dirs::home_dir()` — the idiom used
/// everywhere else in this codebase — keeps the catastrophic tier armed there.
/// Without the fallback `home_dir` is `None` on Windows, and every home-path
/// protection (`~`, `~/.ssh`, `~/.aws`, `~/.gnupg`) silently degrades to
/// "not catastrophic".
fn dirs_home() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(dirs::home_dir)
}

/// Case-insensitive membership test for [`DESTRUCTIVE_COMMANDS`].
///
/// Windows command names are case-insensitive and PowerShell cmdlets are
/// conventionally PascalCase (`Remove-Item`), so a case-sensitive lookup left
/// every PowerShell destructive cmdlet unmatched — the exact class of command
/// the bash tool's own schema tells the model to use.
fn is_destructive_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    // `mkfs.ext4`, `wipefs.sha256`, `del.exe` are the real program names on
    // disk; the bare stem is what the list holds.
    let stem = lower.split_once('.').map(|(s, _)| s).unwrap_or(&lower);
    DESTRUCTIVE_COMMANDS.contains(&lower.as_str()) || DESTRUCTIVE_COMMANDS.contains(&stem)
}

/// Commands that destroy data as their primary purpose.
///
/// Presence here does not by itself mean danger: `rm` inside the working
/// directory is routine. It means "inspect the targets".
const DESTRUCTIVE_COMMANDS: &[&str] = &[
    // POSIX. Matched on the stem too, so `mkfs.ext4` and `wipefs.sha256`
    // resolve to their `mkfs` / `wipefs` entries.
    "rm",
    "rmdir",
    "shred",
    "unlink",
    "truncate",
    "dd",
    "mkfs",
    "fdisk",
    "parted",
    "wipefs",
    "srm",
    // Windows commands. `del`/`erase` remove files, `rd` removes trees,
    // `format`/`diskpart` destroy volumes. These were missing entirely, so
    // `del /f /s /q C:\Users\me\Documents` classified as Safe on the platform
    // where the gate matters most.
    "del",
    "erase",
    "rd",
    "format",
    "diskpart",
    "cipher",
    "fsutil",
    "del.exe",
    // PowerShell cmdlets. `Remove-Item -Recurse -Force` is `rm -rf`, and the
    // bash tool's own schema tells the model to reach for
    // `powershell -Command '...'`, so omitting these left the documented
    // Windows path completely unguarded.
    "remove-item",
    "clear-content",
    "set-content",
    "out-file",
    "new-item",
    "format-volume",
    "initialize-disk",
    "remove-partition",
    "clear-disk",
    "remove-vm",
    "stop-vm",
    "set-mppreference",
    "takeown",
];

/// Commands that run another command. The real program is one of their
/// arguments, so `sudo rm -rf ~` must be unwrapped before classification or the
/// destructive verb is never seen at all.
///
/// `eval` is deliberately absent: it is not a transparent wrapper but a
/// *string* evaluator, so `eval "rm -rf ~"` must be handled by the
/// opaque-shell path instead. Listing it here consumed the token and left the
/// quoted script as the "program name", which matched nothing.
///
/// This table is the single source of truth for wrapper programs: the
/// engagement scope gate (`alphacode_app_core::tool::scope`) reads it too,
/// so a wrapper added here is unwrapped by both gates and the two can never
/// drift apart (a drift test in the scope gate pins that behaviour).
pub const WRAPPER_COMMANDS: &[&str] = &[
    "sudo", "doas", "env", "nice", "ionice", "time", "timeout", "nohup", "xargs", "command",
    "builtin", "exec", "setsid", "stdbuf", "chroot", "su", "watch",
];

/// Wrapper options that consume the following word as their value.
///
/// Shared with the engagement scope gate for the same reason as
/// [`WRAPPER_COMMANDS`]: one table, read by both gates.
pub const WRAPPER_FLAGS_WITH_VALUES: &[&str] = &[
    "-n",
    "-u",
    "-s",
    "-c",
    "-k",
    "--signal",
    "--adjustment",
    "--user",
];

/// Shells, which take their program from a string argument we cannot parse
/// reliably. Treated as opaque rather than assumed safe.
///
/// The Windows shells belong here too. `powershell -Command "Remove-Item
/// -Recurse -Force $env:USERPROFILE"` was previously invisible to this gate
/// (and the tool schema actively *instructs* the model to reach for
/// `powershell -Command` / `cmd.exe /C`), so it is a bypass on the platform
/// where it is most dangerous.
///
/// Also the single source of truth for the engagement scope gate, which
/// re-parses these programs' inline `-c` scripts (it excludes `source`,
/// whose program comes from a file rather than an inline string — see
/// `is_shell_script_program` there).
pub const SHELL_COMMANDS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "fish",
    // Windows shells + string evaluators.
    "powershell",
    "powershell.exe",
    "pwsh",
    "pwsh.exe",
    "cmd",
    "cmd.exe",
    "eval",
    "source",
];

/// Whether `name`, appearing in *program position*, is a shell or string
/// evaluator whose real program cannot be parsed reliably.
///
/// `.` (the POSIX `source` builtin) is handled here rather than in
/// [`SHELL_COMMANDS`] because that list is also consulted in *argument*
/// position by the hidden-verb scan. With `.` in the list, every bare `.`
/// argument matched, so `ls .`, `ls -la .`, `find . -type f`, `grep -r foo .`
/// and `cargo fmt .` were all hard-denied as `Catastrophic` — among the most
/// common commands an agent emits. As a program name, `. script.sh` is still
/// correctly treated as opaque.
fn is_shell_program(name: &str) -> bool {
    SHELL_COMMANDS.contains(&name) || name == "."
}

/// Commands that are destructive only with specific flags.
const CONDITIONALLY_DESTRUCTIVE: &[(&str, &[&str])] = &[
    ("find", &["-delete", "-exec"]),
    ("git", &["clean"]),
    ("chmod", &["-R"]),
    ("chown", &["-R"]),
    // `sed -i` rewrites its input in place. `sed` is therefore excluded from
    // [`READ_ONLY_COMMANDS`], which is only coherent if the `-i` form is
    // actually graded — without this it classified as Safe.
    ("sed", &["-i"]),
];

/// Programs that only read: inspecting them cannot damage anything, so their
/// path arguments are not write targets and must not be graded as such.
///
/// Kept deliberately tight. Anything that can write is excluded, even in a
/// mode that is usually read-only:
/// * `sed` and `awk` — `sed -i` rewrites in place;
/// * `install`, `tee`, `dd` — write by design (`dd` is already destructive);
/// * every program in [`DESTRUCTIVE_COMMANDS`] and
///   [`CONDITIONALLY_DESTRUCTIVE`], which are graded by their own rules;
/// * interpreters (`python`, `perl`, `node`) — arbitrary side effects.
///
/// An unknown program is treated as *not* read-only, so this can only ever
/// preserve today's behaviour for anything not deliberately listed.
const READ_ONLY_COMMANDS: &[&str] = &[
    // Listing / navigating.
    "ls",
    "dir",
    "pwd",
    "tree",
    "find",
    "locate",
    // Reading file contents.
    "cat",
    "bat",
    "type",
    "head",
    "tail",
    "tac",
    "less",
    "more",
    "nl",
    "od",
    "xxd",
    "hexdump",
    "strings",
    "column",
    // Searching.
    "grep",
    "egrep",
    "fgrep",
    "rg",
    "ag",
    "ack",
    // Text transforms that cannot write without a redirect (graded separately).
    "sort",
    "uniq",
    "cut",
    "tr",
    "rev",
    "wc",
    // Metadata.
    "file",
    "stat",
    "du",
    "df",
    "basename",
    "dirname",
    "realpath",
    "readlink",
    // Git Bash / MSYS path translator: converts the format of a path
    // argument and reads nothing else. Without it `cygpath -w <file>
    // 2>/dev/null` graded `<file>` as a write target, which is how a
    // one-line "where is my PDF" lookup got denied.
    "cygpath",
    "md5sum",
    "sha1sum",
    "sha256sum",
    "cksum",
    "diff",
    "cmp",
    // Environment / identity.
    "echo",
    "printf",
    "env",
    "printenv",
    "whoami",
    "id",
    "hostname",
    "uname",
    "date",
    "which",
    "where",
    "whereis",
    "jq",
    "man",
    "info",
];

/// Case-insensitive membership test for [`READ_ONLY_COMMANDS`].
///
/// Matches on the stem like [`is_destructive_name`], so `ls.exe` and
/// `find.exe` resolve to their entries.
fn is_read_only_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let stem = lower.split_once('.').map(|(s, _)| s).unwrap_or(&lower);
    READ_ONLY_COMMANDS.contains(&lower.as_str()) || READ_ONLY_COMMANDS.contains(&stem)
}

/// How a program names the paths it writes.
///
/// Presence here does not mean the command is destructive; it means part of its
/// operand list is *output*, so a protected path there can be overwritten,
/// replaced or extended even though nothing is recursively deleted. `dd` is
/// absent because it names its output with an `of=` operand, which the generic
/// target scan already unwraps.
///
/// The distinction between "last operand" and "every operand" is load-bearing
/// for false positives: `ln -s ../src/lib.rs link.rs` reads a path above the
/// working directory and writes inside it, so grading every operand reported
/// the *source* as an outside-the-workspace write and denied a routine command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WriteShape {
    /// Only the final non-flag operand is written (`cp`, `install`, `rsync`,
    /// `ln`). Everything before it is read.
    LastOperand,
    /// Every non-flag operand is written, so all of them are graded (`tee`,
    /// `truncate`).
    EveryOperand,
    /// The final operand is written *and* the others are consumed, so both the
    /// write and the removal are graded (`mv`).
    LastOperandAndSources,
}

fn write_shape(program: &str) -> Option<WriteShape> {
    match program {
        "cp" | "install" | "rsync" | "ln" | "link" => Some(WriteShape::LastOperand),
        "tee" | "truncate" => Some(WriteShape::EveryOperand),
        "mv" | "move" => Some(WriteShape::LastOperandAndSources),
        _ => None,
    }
}

/// What happens to an operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OperandRole {
    /// The path being written. Unknown values escalate.
    Written,
    /// The path being read and, for `mv`, removed. Only a protected source
    /// escalates; an ordinary source is invisible to this check so that
    /// `mv ~/Downloads/notes.md .` and `cp *.gz /tmp/` stay routine.
    Consumed,
}

/// Operands of `program` paired with what the command does to them.
///
/// Globs and substitutions are not dropped: for a *written* operand an unknown
/// value escalates, because `cp data.tar "$DEST"` could land anywhere. For a
/// *consumed* operand the caller ignores unknowns, because a glob source is the
/// ordinary shape of `cp *.gz /tmp/` and cannot be resolved from static text.
fn write_operands(program: &str, tokens: &[Token]) -> Vec<(String, OperandRole)> {
    let Some(shape) = write_shape(program) else {
        return Vec::new();
    };
    // Operands only: a flag is never a path, and `--` ends option parsing.
    let operands: Vec<&Token> = tokens
        .iter()
        .skip(1)
        .filter(|token| !token.is_operator && !token.is_flag_for(program))
        .collect();
    let mut out: Vec<(String, OperandRole)> = Vec::new();
    let last = operands.len().saturating_sub(1);
    for (index, token) in operands.iter().enumerate() {
        let text = token.text.as_str();
        if text.is_empty() || text == "-" {
            continue;
        }
        let role = match shape {
            WriteShape::EveryOperand => OperandRole::Written,
            WriteShape::LastOperand => {
                if index == last {
                    OperandRole::Written
                } else {
                    continue;
                }
            }
            // `mv` writes the last operand and removes the rest, so a protected
            // source is as destructive as a protected destination.
            WriteShape::LastOperandAndSources => {
                if index == last {
                    OperandRole::Written
                } else {
                    OperandRole::Consumed
                }
            }
        };
        out.push((text.to_owned(), role));
    }
    out
}

/// Whether a write destination has no statically known value.
///
/// Mirrors the sigils [`paths::expand`] resolves (the home-indirection
/// variables, `$TMPDIR`, `$ALPHACODE_SCRATCH_DIR`) and the ones it cannot
/// (`$VAR`, `` `cmd` ``, `%VAR%`, globs). `$HOME` is *resolved* before this
/// is consulted, so a home destination is graded as the protected path it
/// really is rather than as merely unknown.
fn destination_is_unresolved(raw: &str) -> bool {
    if raw.contains(['*', '?']) {
        return true;
    }
    paths::has_unresolved_substitution(raw)
}

/// Whether a token is a `NAME=value` environment assignment rather than a word.
///
/// Requires a valid shell identifier before the `=`. A loose `contains('=')`
/// would also swallow legitimate path arguments like `a=b.txt` or
/// `?filter=name`, hiding the real program.
fn is_assignment(text: &str) -> bool {
    let Some((name, _)) = text.split_once('=') else {
        return false;
    };
    if name.is_empty() {
        return false;
    }
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Drop leading `VAR=value` tokens from a segment.
fn strip_leading_assignments(mut tokens: &[Token]) -> &[Token] {
    while let Some(first) = tokens.first() {
        if is_assignment(&first.text) {
            tokens = &tokens[1..];
        } else {
            break;
        }
    }
    tokens
}

/// The directory a bare `cd` segment moves the shell to, if the segment is
/// exactly that and nothing else.
///
/// Relative targets of later segments resolve against the directory the
/// shell is *actually in* when they run. Grading them against the tool
/// call's original working directory misjudged both directions:
/// `cd /tmp && rm -rf probe` read as an in-project delete (it is a temp
/// delete — same verdict, wrong reason), and `cd ~/other && rm -rf build`
/// read as an in-project delete when the delete is really outside the
/// project and deserves its Confirm. A `cd` with no argument goes home;
/// `cd -` and flag forms are left untracked (the previous directory is not
/// statically known), which falls back to grading against the original
/// working directory.
fn cd_target(tokens: &[Token], ctx: &RiskContext) -> Option<std::path::PathBuf> {
    let tokens = strip_leading_assignments(tokens);
    let first = tokens.first()?;
    if first.basename() != "cd" || first.was_quoted {
        return None;
    }
    match tokens.get(1) {
        None => ctx.home_dir.clone(),
        Some(target) => {
            if target.is_operator || target.text == "-" || target.text.starts_with('-') {
                return None;
            }
            // Anything after the directory (`cd dir extra`, a redirect) is
            // not the plain form; leave the base unchanged rather than
            // guess.
            if tokens.len() > 2 {
                return None;
            }
            Some(paths::expand(&target.text, ctx))
        }
    }
}

/// Assess a single shell command string.
///
/// This is the crate's entry point and is intentionally total: any input,
/// including garbage, produces an assessment rather than an error.
pub fn assess(command: &str, ctx: &RiskContext) -> RiskAssessment {
    // Tokenize once: hunt-mode hardening and the destructive-command
    // rules grade the same segments. (Hardening used to tokenize
    // the command a second time, allocating a fresh String per
    // token, on every hunt-mode bash call.)
    let segments = tokenize::split_segments(command);
    // Hunt-mode hardening findings lead, so the rule id (H1-H6) is the
    // first thing in the refusal/hold explanation.
    let mut findings = if ctx.hunt_mode {
        hardening::assess_hardening_segments(&segments, ctx)
    } else {
        Vec::new()
    };
    // Segments run in order in one shell, so a `cd` in an early segment
    // changes the base later segments resolve against.
    let mut effective_ctx = ctx.clone();

    for segment in &segments {
        if let Some(dir) = cd_target(segment, &effective_ctx) {
            // Only the resolution base moves. `working_dir` stays the
            // session's directory, so a delete inside a directory the
            // command merely passed through still grades as outside the
            // working directory (see `RiskContext::resolution_dir`).
            effective_ctx.resolution_dir = Some(dir);
        }
        assess_segment(segment, &effective_ctx, &mut findings);
    }

    if findings.is_empty() {
        return RiskAssessment::safe();
    }
    RiskAssessment::from_findings(findings)
}

/// Assess a process invocation whose arguments are already separated.
pub fn assess_argv(program: &str, args: &[String], ctx: &RiskContext) -> RiskAssessment {
    let tokens: Vec<_> = std::iter::once(program)
        .chain(args.iter().map(String::as_str))
        .map(Token::word)
        .collect();
    let mut findings = Vec::new();
    if ctx.hunt_mode {
        // Re-quote argv into a command line so the same hardening
        // rules apply; single quotes keep argument boundaries intact
        // for the tokenizer.
        let quoted: Vec<String> = std::iter::once(program)
            .chain(args.iter().map(String::as_str))
            .map(|arg| format!("'{}'", arg.replace('\'', "'\\''")))
            .collect();
        findings.extend(hardening::assess_hardening(&quoted.join(" "), ctx));
    }
    assess_segment(&tokens, ctx, &mut findings);
    RiskAssessment::from_findings(findings)
}

/// Strip the shell punctuation that can cling to a word inside a command
/// substitution (`$(alphacode`, `--print-token)`) so the word itself can
/// be compared.
fn clean_shell_word(word: &str) -> &str {
    word.trim_start_matches("$(")
        .trim_start_matches(['`', '('])
        .trim_end_matches([')', ';', ',', '&', '|', '`'])
}

/// Words a token contributes to a sequence scan. A token carrying a
/// command substitution is several executed words glued into one token
/// (`echo "$(alphacode bugbounty --print-token)"`); any other token is
/// one word, however many spaces its quoted text contains — a quoted
/// mention is data, not an invocation.
fn token_words(token: &Token) -> Vec<String> {
    if token.text.contains("$(") || token.text.contains('`') {
        token
            .text
            .split_whitespace()
            .map(|word| clean_shell_word(word).to_string())
            .collect()
    } else {
        vec![clean_shell_word(&token.text).to_string()]
    }
}

fn is_alphacode_binary_word(word: &str) -> bool {
    let base = word
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(word)
        .to_ascii_lowercase();
    matches!(
        base.as_str(),
        "alphacode"
            | "alphacode.exe"
            | "alphacode.cmd"
            | "alphacode.bat"
            | "alphacode.ps1"
            | "alphacode.com"
    )
}

/// Whether this segment would run `alphacode bugbounty --print-token` —
/// the operator-only grant issuance — from inside an agent tool call.
///
/// That command mints a fresh engagement grant for whatever scope its
/// arguments name and prints the token, so an agent that can run it can
/// authorize itself for any host: the exact self-authorize hole the
/// grant exists to close. The operator running it in their own terminal
/// never passes through this gate and is unaffected.
///
/// Recognised forms: the binary by bare name or any path
/// (`./target/debug/alphacode`, `C:\...\alphacode.exe`), behind env
/// assignments and wrappers (already unwrapped by the caller, and also
/// caught by the sequence scan below), inside `sh -c '...'` (the shell
/// branch recurses into this function), inside a command substitution,
/// and via `cargo run -- bugbounty --print-token`. A read-only program
/// merely mentioning the words (`grep -rn "alphacode bugbounty
/// --print-token" docs/`, `echo alphacode bugbounty --print-token`) is
/// not an invocation and stays allowed, unless a substitution makes the
/// mention execute. This is a static parser, not a sandbox: a program
/// name computed at runtime (`$BIN bugbounty --print-token`) is not
/// recognised, which is why the grant file itself is also guarded.
/// Which operator-only CLI invocation a segment would run, if any:
/// grant issuance (`--print-token`), recording a submission decision
/// (`bugbounty decide`), or approving a submission transaction
/// (`bugbounty submissions ... approve`). All three record an
/// operator authorization, so all three are refused from agent
/// tools; the operator's own terminal never passes through here.
fn segment_invokes_operator_only_cli(
    tokens: &[Token],
    program_is_inert: bool,
) -> Option<&'static str> {
    let has_substitution = tokens
        .iter()
        .any(|token| token.text.contains("$(") || token.text.contains('`'));
    if program_is_inert && !has_substitution {
        return None;
    }
    let words: Vec<String> = tokens.iter().flat_map(token_words).collect();
    let is_subcommand = |word: &str| matches!(word, "bugbounty" | "bug-bounty");
    let operator_only = |rest: &[String]| -> Option<&'static str> {
        if !rest.iter().any(|w| is_subcommand(w)) {
            return None;
        }
        if rest
            .iter()
            .any(|w| w == "--print-token" || w.starts_with("--print-token="))
        {
            return Some("alphacode bugbounty --print-token");
        }
        // `decide` / `approve` must follow the bugbounty subcommand
        // (a bare word elsewhere in the line is data, e.g. a task
        // text mentioning a decision).
        let after = rest
            .iter()
            .position(|w| is_subcommand(w))
            .map(|index| &rest[index + 1..])
            .unwrap_or(&[]);
        if after.first().is_some_and(|w| w == "decide") {
            return Some("alphacode bugbounty decide");
        }
        if after.first().is_some_and(|w| w == "submissions") && after.iter().any(|w| w == "approve")
        {
            return Some("alphacode bugbounty submissions approve");
        }
        None
    };
    for (index, word) in words.iter().enumerate() {
        let rest = &words[index + 1..];
        if is_alphacode_binary_word(word)
            && let Some(label) = operator_only(rest)
        {
            return Some(label);
        }
        // `cargo run [--bin alphacode] -- bugbounty --print-token` builds
        // and runs this same binary without naming it in program position.
        if word.rsplit(['/', '\\']).next() == Some("cargo")
            && rest.first().is_some_and(|w| w == "run")
            && let Some(label) = operator_only(rest)
        {
            return Some(label);
        }
    }
    None
}

/// The first word in this segment that names the engagement grant file
/// as something the command would actually touch, if any.
///
/// Reading the grant leaks the token; writing it mints a grant. Both are
/// denied at the catastrophic tier. Two mention forms stay allowed
/// because they touch nothing: a search pattern (`grep -rn
/// ~/.alphacode/engagement.token docs/` — the first operand is the
/// pattern, later operands are files and are denied) and a plain
/// `echo`/`printf` of the path. A command substitution executes even
/// inside those programs, so it voids both allowances, as does a
/// redirect onto the file. Quoted text is data and is skipped unless it
/// carries a substitution; `sh -c 'cat ~/.alphacode/engagement.token'`
/// is caught when the shell branch recurses on the script.
fn segment_names_engagement_grant(tokens: &[Token]) -> Option<String> {
    // An assignment-only segment (`f=~/.alphacode/engagement.token`) has
    // no program; it still names the grant, for a later segment to use.
    let program_index = tokens
        .iter()
        .position(|token| !is_assignment(&token.text) && !token.is_operator)
        .unwrap_or(tokens.len());
    let program = tokens
        .get(program_index)
        .map(|token| token.basename())
        .unwrap_or_default();
    let search_program = matches!(
        program.as_str(),
        "grep" | "egrep" | "fgrep" | "rg" | "ag" | "ack"
    );
    let echo_program = matches!(program.as_str(), "echo" | "printf");
    let mut pattern_seen = false;
    for (index, token) in tokens.iter().enumerate() {
        let has_substitution = token.text.contains("$(") || token.text.contains('`');
        // For a search program the first non-flag operand after the
        // program is the pattern; a grant path there is a mention. A
        // `-f`/`--file` operand is read as the pattern file, so it is
        // not a mention even in pattern position.
        let previous = index.checked_sub(1).map(|i| &tokens[i]);
        let pattern_file_operand =
            previous.is_some_and(|prev| matches!(prev.text.as_str(), "-f" | "--file"));
        let is_pattern_operand = search_program
            && index > program_index
            && !token.is_operator
            && !token.is_flag()
            && !pattern_seen
            && !pattern_file_operand;
        if search_program && index > program_index && !token.is_operator && !token.is_flag() {
            pattern_seen = true;
        }
        if token.was_quoted && !has_substitution {
            continue;
        }
        for word in token_words(token) {
            if !paths::shell_word_names_engagement_grant(&word) {
                continue;
            }
            if token.is_redirect_target() || has_substitution {
                return Some(word);
            }
            if echo_program || is_pattern_operand {
                continue;
            }
            return Some(word);
        }
    }
    None
}

/// Grade every redirect destination in a segment as a write target.
/// Used on paths that return before the main target grading (shell
/// invocations), where the outer redirect would otherwise be invisible.
fn grade_redirect_targets(tokens: &[Token], ctx: &RiskContext, findings: &mut Vec<RiskFinding>) {
    for target in tokens.iter().filter(|t| t.is_redirect_target()) {
        let expanded = paths::expand(&target.text, ctx);
        if let Some(finding) = paths::classify_target(&expanded, &target.text, false, ctx) {
            findings.push(finding);
        }
    }
}

/// Virtualenv activation scripts (`source .venv/bin/activate`) are the
/// routine, expected use of `source`; they only adjust the shell
/// environment. Matched by basename so any venv layout qualifies.
fn is_venv_activate_script(path: &str) -> bool {
    let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
    base == "activate" || base.starts_with("activate.")
}

fn assess_segment(tokens: &[Token], ctx: &RiskContext, findings: &mut Vec<RiskFinding>) {
    // The operator engagement grant file is never an agent tool's to
    // read or write: reading it leaks the token that authorizes scope,
    // writing it mints a grant. Checked before everything else, on the
    // raw segment, so assignments (`f=~/.alphacode/engagement.token`),
    // redirects and substitutions are seen in their original spelling.
    // Catastrophic tier: no justification unlocks it. The operator's
    // own terminal does not pass through this gate.
    if let Some(word) = segment_names_engagement_grant(tokens) {
        findings.push(RiskFinding {
            level: RiskLevel::Catastrophic,
            reason: "would read or write the operator engagement grant file \
                     (~/.alphacode/engagement.token), which holds the token that \
                     authorizes bug-bounty scope; only the operator may touch it, \
                     outside agent tools"
                .to_string(),
            target: Some(word),
        });
        return;
    }
    // A literal `for source in a b` header contains a variable name and data,
    // not an invocation of the `source` builtin. Bodies are separate segments
    // and still assessed. Dynamic substitutions remain on the cautious path.
    if tokens.first().is_some_and(|token| token.text == "for")
        && tokens.get(2).is_some_and(|token| token.text == "in")
        && tokens.get(1).is_some_and(|token| {
            let mut chars = token.text.chars();
            chars
                .next()
                .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
                && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        })
        && tokens[3..].iter().all(|token| {
            !token.text.contains(['$', '`'])
                && token.text != "do"
                && !token.is_redirect_target()
                && !token.is_operator
        })
    {
        return;
    }
    // Leading `VAR=value` assignments set the environment for the command that
    // follows and are not the command. They must be stripped *before* the
    // wrapper loop: the loop only skipped them after a wrapper program, so a
    // segment that begins with an assignment never got unwrapped and its
    // `program_name` became the assignment itself. `LANG=C rm -rf ~` therefore
    // classified as Safe.
    // These reserved words introduce a separately tokenized command body;
    // they are not the executable. Keep inspecting that body's real program.
    let tokens = if tokens
        .first()
        .is_some_and(|token| matches!(token.text.as_str(), "do" | "then" | "else"))
    {
        &tokens[1..]
    } else {
        tokens
    };
    let mut tokens = strip_leading_assignments(tokens);

    // Strip wrapper programs (`sudo`, `env`, `xargs`, ...) so the destructive
    // verb underneath is the one we classify. Without this, any common prefix
    // is a complete bypass.
    let mut wrapped_by: Option<String> = None;
    loop {
        let Some(first) = tokens.first() else {
            // Ran off the end while unwrapping: the payload is invisible.
            if let Some(wrapper) = wrapped_by {
                findings.push(RiskFinding {
                    level: RiskLevel::Confirm,
                    reason: format!(
                        "`{wrapper}` runs another command that could not be \
                         identified statically"
                    ),
                    target: None,
                });
            }
            return;
        };
        let name = first.basename();
        if !WRAPPER_COMMANDS.contains(&name.as_str()) {
            break;
        }
        wrapped_by = Some(name.clone());
        // Skip the wrapper plus its own options and `VAR=value` assignments,
        // landing on the wrapped program. Options that take a separate value
        // (`nice -n 10`, `timeout 5`) must consume that value too.
        let rest = &tokens[1..];
        let mut idx = 0;
        while idx < rest.len() {
            let token = &rest[idx];
            if token.is_operator || is_assignment(&token.text) {
                idx += 1;
                continue;
            }
            if token.is_flag_for(&name) {
                idx += 1;
                // A short flag known to take an argument consumes the next word.
                if WRAPPER_FLAGS_WITH_VALUES.contains(&token.text.as_str()) && idx < rest.len() {
                    idx += 1;
                }
                continue;
            }
            // A bare number is an operand of the wrapper itself (`timeout 5`),
            // not the program to run.
            if token.text.chars().all(|c| c.is_ascii_digit() || c == '.') {
                idx += 1;
                continue;
            }
            break;
        }
        tokens = &rest[idx..];
    }
    let Some(program) = tokens.first() else {
        // A wrapper with nothing recognizable after it hides its payload.
        if let Some(wrapper) = wrapped_by {
            findings.push(RiskFinding {
                level: RiskLevel::Confirm,
                reason: format!(
                    "`{wrapper}` runs another command that could not be \
                     identified statically"
                ),
                target: None,
            });
        }
        return;
    };
    let program_name = program.basename();

    // `diskpart /s <file>` executes a language of partition and volume
    // operations from the file; the script path is not the affected target.
    // Its contents are opaque here, so require confirmation before any
    // diskpart invocation rather than grading the script file as a write path.
    if program_name
        .split_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(&program_name)
        == "diskpart"
    {
        findings.push(RiskFinding {
            level: RiskLevel::Confirm,
            reason: "`diskpart` can repartition or format disks, and its effects cannot be determined statically".to_string(),
            target: tokens
                .iter()
                .skip(1)
                .find(|token| !token.is_flag_for(&program_name) && !token.is_operator)
                .map(|token| token.text.clone()),
        });
        return;
    }

    // `mkfs.ext4`, `mkfs.xfs`, `mke2fs`, `wipefs.sha256` etc. are the real
    // program names on disk — the bare stem in the list never matches, so
    // `mkfs.ext4 /dev/sda1` classified as Safe. `is_destructive_name` also
    // lowercases, because Windows command names are case-insensitive and
    // PowerShell cmdlets are conventionally PascalCase.
    let is_destructive = is_destructive_name(&program_name);

    // Defense in depth for wrappers whose option grammar we could not parse.
    // The unwrap loop stops at the first word it does not recognise as a
    // wrapper operand, so `chroot /tmp/jail rm -rf ~`, `su - root -c "..."` and
    // `xargs -I {} rm -rf ~` all leave a *non-program* in slot 0 and hide the
    // destructive verb behind it. Rather than trying to model every wrapper's
    // flag grammar, scan the whole segment for a known destructive verb; if one
    // is present the segment is unsafe no matter what we think runs first.
    //
    // Two exclusions keep this from denying ordinary work. Before, *any*
    // occurrence of a shell name anywhere in the segment was Catastrophic, so
    // `grep -rn "sh" src/`, `git commit -m "fix the sh wrapper"` and
    // `echo "run bash later"` were all hard-denied -- and Catastrophic is
    // explicitly "no amount of model justification can unlock it", so the agent
    // had no way forward. Measured on one session that denied 6 of 7 ordinary
    // commands purely for *mentioning* a shell:
    //
    //   * A word that was quoted in the original command is data, not code. A
    //     shell name in a grep pattern, a commit message or an echo body is
    //     never executed. `docker run img sh -c "rm -rf ~"` still fires: the
    //     `sh` there is its own unquoted token, and the quoted part is the
    //     script, which the program-position branch below assesses directly.
    //   * A program that only reads cannot execute anything, so its arguments
    //     are inert by construction -- as long as it is not in one of its
    //     destructive forms. `find -exec sh -c "..."` is exactly why `find`
    //     needs the conditional-flag carve-out.
    let conditional_flags_now = CONDITIONALLY_DESTRUCTIVE
        .iter()
        .find(|(name, _)| *name == program_name)
        .map(|(_, flags)| *flags);
    let in_destructive_form = conditional_flags_now
        .is_some_and(|flags| tokens.iter().any(|t| flags.contains(&t.text.as_str())));
    let program_is_inert = !in_destructive_form
        && is_read_only_name(&program_name)
        && !is_shell_program(&program_name);

    // Grant issuance is operator-only. `alphacode bugbounty
    // --print-token --scope <anything>` run from a tool call mints a
    // grant for an arbitrary scope and prints its token, after which
    // `investigation action=authorize` succeeds — self-authorization.
    // Denied at the catastrophic tier, after wrapper unwrapping so
    // `env X=1 alphacode ...`, `sudo alphacode ...` and binary-path
    // forms are seen for what they are; the sequence scan also catches
    // the invocation nested behind another program or a substitution.
    if let Some(label) = segment_invokes_operator_only_cli(tokens, program_is_inert) {
        findings.push(RiskFinding {
            level: RiskLevel::Catastrophic,
            reason: format!(
                "would run `{label}`, which records an operator authorization \
                 (engagement grant or submission decision); that is operator-only \
                 and must happen in the operator's own terminal, never from an \
                 agent tool call"
            ),
            target: Some(label.to_string()),
        });
        return;
    }

    // curl's URL, HTTP method and payload arguments are data, not nested
    // shell programs. A URL ending in /format or a response pattern containing
    // `sh` must not be classified as a local disk-format command. Inspect its
    // actual file destinations separately, including redirects below.
    let is_curl = matches!(program_name.as_str(), "curl" | "curl.exe");
    if is_curl {
        let mut args = tokens.iter().skip(1);
        while let Some(arg) = args.next() {
            let text = arg.text.as_str();
            let destination = if matches!(
                text,
                "-o" | "--output"
                    | "-D"
                    | "--dump-header"
                    | "--trace"
                    | "--trace-ascii"
                    | "--stderr"
                    | "--cookie-jar"
                    | "-c"
            ) {
                args.next().map(|value| value.text.as_str())
            } else {
                [
                    "--output=",
                    "--dump-header=",
                    "--trace=",
                    "--trace-ascii=",
                    "--stderr=",
                    "--cookie-jar=",
                    "-o",
                    "-D",
                    "-c",
                ]
                .iter()
                .find_map(|prefix| text.strip_prefix(prefix).filter(|v| !v.is_empty()))
            };
            if let Some(raw) = destination.filter(|value| *value != "-")
                && let Some(finding) =
                    paths::classify_target(&paths::expand(raw, ctx), raw, false, ctx)
            {
                findings.push(finding);
            }
        }
    }

    if !is_destructive && !is_shell_program(&program_name) && !program_is_inert && !is_curl {
        let exec_flag = |text: &str| {
            matches!(
                text,
                "-c" | "-lc"
                    | "-ic"
                    | "-cl"
                    | "-cil"
                    | "-C"
                    | "--command"
                    | "-exec"
                    | "-execdir"
                    | "/c"
                    | "/C"
            )
        };
        let hidden = tokens.iter().enumerate().skip(1).find_map(|(i, t)| {
            // A quoted argument can itself be a whole command string
            // (`su - root -c "rm -rf ~"`), so the scan has to look *inside*
            // each token as well as at the token itself.
            let mut words: Vec<String> = t.text.split_whitespace().map(str::to_string).collect();
            words.push(t.basename());
            let prev = tokens.get(i.saturating_sub(1));
            let prev_is_exec_flag = prev.is_some_and(|p| exec_flag(&p.text));
            let prev_is_flag = prev.is_some_and(|p| p.is_flag_for(&program_name));
            for name in words {
                let name = name.rsplit(['/', '\\']).next().unwrap_or(&name).to_string();
                let is_destructive_word = is_destructive_name(&name);
                let is_shell_word = SHELL_COMMANDS.contains(&name.as_str());
                if !is_destructive_word && (t.was_quoted || !is_shell_word) {
                    continue;
                }
                let next = tokens.get(i + 1);
                let next_is_command_flag = next.is_some_and(|n| exec_flag(&n.text));
                let shell_exec = is_shell_word
                    && (prev_is_exec_flag || next_is_command_flag || wrapped_by.is_some());
                let destructive_exec =
                    is_destructive_word && (prev_is_exec_flag || wrapped_by.is_some());
                let executable = shell_exec || destructive_exec;
                // Plain argument mentions (e.g. `npm run sh`,
                // `helper --label rm`) are not invocations. Still assess
                // ambiguous destructive words as nested commands so real
                // execution like `docker run image rm -rf /` is caught.
                if !executable {
                    if wrapped_by.is_none() && is_destructive_word && !prev_is_flag && !t.was_quoted
                    {
                        return Some((i, name, false, true));
                    }
                    continue;
                }
                if prev_is_flag && !prev_is_exec_flag && !(t.was_quoted && wrapped_by.is_some()) {
                    continue;
                }
                return Some((i, name, t.was_quoted, false));
            }
            None
        });
        if let Some((hidden_index, name, was_quoted, mention_only)) = hidden {
            let before = findings.len();
            if !was_quoted {
                let nested = tokens[hidden_index].basename();
                if is_destructive_name(&nested) || is_shell_program(&nested) {
                    assess_segment(&tokens[hidden_index..], ctx, findings);
                }
            } else if wrapped_by.is_some() {
                for segment in tokenize::split_segments(&tokens[hidden_index].text) {
                    assess_segment(&segment, ctx, findings);
                }
            }
            let had_nested = findings.len() > before;
            if had_nested {
                return;
            }
            if mention_only {
                // No real destructive/shell effect was resolved; the word was
                // only mentioned as an argument.
                return;
            }
            if wrapped_by.is_some() {
                findings.push(RiskFinding {
                    level: RiskLevel::Confirm,
                    reason: format!(
                        "`{name}` appears inside a `{program_name}` invocation whose \
                         real command line could not be resolved statically"
                    ),
                    target: None,
                });
                return;
            }
            findings.push(RiskFinding {
                level: if SHELL_COMMANDS.contains(&name.as_str()) {
                    RiskLevel::Catastrophic
                } else {
                    RiskLevel::Confirm
                },
                reason: format!(
                    "`{name}` appears inside a `{program_name}` invocation whose \
                     real command line could not be resolved statically"
                ),
                target: None,
            });
            return;
        }
    }

    // A shell invoked with an inline script is opaque to this parser. Assess
    // the script text too, so `sh -c "rm -rf ~"` is not a free pass.
    if is_shell_program(&program_name) {
        // Redirect destinations on the outer command still write files
        // (`sh -c '...' >> /etc/passwd`); grade them before returning.
        grade_redirect_targets(tokens, ctx, findings);
        if matches!(program_name.as_str(), "source" | ".") {
            // Sourcing executes the file's contents in this shell, and those
            // contents are not visible to the parser — grading it Safe made
            // `source ./anything.sh` a free pass outside hunt mode. Virtualenv
            // activation scripts are the one routine exception.
            let script = tokens.iter().skip(1).find(|t| {
                !t.is_flag_for(&program_name) && !t.is_operator && !t.is_redirect_target()
            });
            match script {
                Some(script) if is_venv_activate_script(&script.text) => {}
                Some(script) => findings.push(RiskFinding {
                    level: RiskLevel::Confirm,
                    reason: format!(
                        "`source {}` executes that file's contents in the shell, \
                         which cannot be inspected statically",
                        script.text
                    ),
                    target: Some(script.text.clone()),
                }),
                None => findings.push(RiskFinding {
                    level: RiskLevel::Confirm,
                    reason: "`source` with no identifiable script executes code \
                             that cannot be inspected statically"
                        .to_string(),
                    target: None,
                }),
            }
            return;
        }
        for token in tokens
            .iter()
            .skip(1)
            .filter(|t| !t.is_flag_for(&program_name) && !t.is_redirect_target())
        {
            for segment in tokenize::split_segments(&token.text) {
                assess_segment(&segment, ctx, findings);
            }
        }
        return;
    }

    // `is_destructive` (including the `mkfs.ext4`-style stem match) is computed
    // once, above, before the shell handling.
    let conditional_flags = CONDITIONALLY_DESTRUCTIVE
        .iter()
        .find(|(name, _)| *name == program_name)
        .map(|(_, flags)| *flags);

    // Writing *into* a protected location is as damaging as destroying it.
    //
    // The rest of this function asks "what would this destroy". That question
    // cannot see `cp key ~/.ssh/authorized_keys`, `tee /etc/passwd`,
    // `ln -sf x ~/.ssh/authorized_keys` or `rsync --delete a/ ~/`, because none
    // of them is destructive and none writes through a redirect. Measured
    // before this check existed, all five classified as `Safe` and ran with no
    // reflection turn — an SSH-key persistence primitive, which is a worse
    // outcome than the recursive delete this crate was written for. Checked
    // before the redirect-only early return so it also grades `cp` with no
    // redirect at all.
    if !is_destructive && !is_curl && !is_shell_program(&program_name) {
        for (raw, role) in write_operands(&program_name, tokens) {
            let expanded = paths::expand(&raw, ctx);
            let protected = paths::is_catastrophic_target(&expanded, ctx);
            // A consumed operand that is not itself protected is uninteresting:
            // `cp *.gz /tmp/` and `cp ~/Downloads/notes.md .` are routine, and a
            // glob source has no resolvable value to grade.
            if role == OperandRole::Consumed && !protected {
                continue;
            }
            if protected {
                // The wording must match the operation. `mv /etc/passwd
                // /tmp/x` removes its source; telling the model it "would
                // write into" that path describes an act the command never
                // performs, so its reflection turn cannot be about the real
                // deletion.
                let reason = match role {
                    OperandRole::Written => format!(
                        "`{program_name}` would write into a protected system or \
                         home path, which can persist code, replace credentials \
                         or destroy data without a recursive delete"
                    ),
                    OperandRole::Consumed => format!(
                        "`{program_name}` would remove or move a protected \
                         system or home path, which destroys credentials or \
                         data and cannot be undone"
                    ),
                };
                findings.push(RiskFinding {
                    level: RiskLevel::Catastrophic,
                    reason,
                    target: Some(raw.clone()),
                });
            } else if role == OperandRole::Written && destination_is_unresolved(&raw) {
                // The destination is computed at runtime or is a glob, so it
                // has no statically known value. `cp data.tar "$DEST"` could
                // write anywhere; it must not be graded as a routine in-tree
                // copy just because the unresolved text happens to resolve
                // there.
                findings.push(RiskFinding {
                    level: RiskLevel::Confirm,
                    reason: format!(
                        "`{program_name}` writes to a destination computed at \
                         runtime or matched by a glob, so the path cannot be \
                         checked in advance"
                    ),
                    target: Some(raw.clone()),
                });
            } else if role == OperandRole::Written
                && !paths::is_inside_working_dir(&expanded, ctx)
                && !paths::is_disposable_path(&expanded)
            {
                findings.push(RiskFinding {
                    level: RiskLevel::Confirm,
                    reason: format!(
                        "`{program_name}` writes to a path outside the working \
                         directory"
                    ),
                    target: Some(expanded.display().to_string()),
                });
            }
        }
    }

    let triggered = if is_destructive {
        true
    } else if let Some(flags) = conditional_flags {
        tokens.iter().any(|t| flags.contains(&t.text.as_str()))
    } else {
        false
    };

    // Output redirection writes a file even with a harmless program:
    // `>` truncates it, `>>` appends to it. Both destinations are graded.
    let redirect_targets: Vec<&Token> = tokens.iter().filter(|t| t.is_redirect_target()).collect();

    if !triggered && redirect_targets.is_empty() {
        return;
    }

    // A read-only program has no write targets among its operands, so grading
    // them as if it did is wrong. `is_catastrophic_target` protects everything
    // under `C:\Users` that is outside the working directory, so grading the
    // operands of a plain lookup turned routine commands into hard denials:
    //
    //   ls ~/go/bin 2>/dev/null
    //   where -a httpx; find ~/ -maxdepth 4 -iname "httpx.exe" 2>/dev/null
    //
    // were both reported as "would destroy a protected path" — the `2>/dev/null`
    // redirect is a write, so the segment was inspected at all, and then every
    // *read* path in it was graded as a write target. The redirect target is
    // still graded (a redirect really does truncate), which is why this only
    // skips the non-redirect operands.
    // A redirect does not turn ordinary arguments into deletion targets.
    // Unknown programs still have their actual output destinations checked;
    // known write operands were checked above independently.
    let mut targets: Vec<&Token> = if !triggered {
        Vec::new()
    } else {
        tokens
            .iter()
            .skip(1)
            .filter(|t| !t.is_flag_for(&program_name) && !t.is_operator)
            .collect()
    };
    targets.extend(redirect_targets.iter().copied());

    // A destructive command fed by a pipe takes its operands from the previous
    // command's output, which we cannot enumerate. `find ~ -type f | xargs rm`
    // is a real deletion of home contents that neither segment reveals on its
    // own, so escalate rather than trust the visible arguments.
    if triggered && tokens.first().is_some_and(|t| t.receives_pipe) {
        findings.push(RiskFinding {
            level: RiskLevel::Confirm,
            reason: format!(
                "`{program_name}` deletes paths supplied by a pipe, so the set \
                 of affected files cannot be checked before it runs"
            ),
            target: None,
        });
    }

    // A destructive program with no parsable target is more suspicious, not
    // less: we could not see what it would touch.
    if triggered && targets.is_empty() {
        findings.push(RiskFinding {
            level: RiskLevel::Confirm,
            reason: format!(
                "`{program_name}` is destructive but its target could not be \
                 determined statically, so its blast radius is unknown"
            ),
            target: None,
        });
        return;
    }

    let recursive = tokens
        .iter()
        .any(|t| t.is_recursive_flag_for(&program_name));

    for target in targets {
        // `dd`'s `if=` operand is its *input*: grading it as a target denied
        // `dd if=/dev/zero of=~/disk.img` as "writes directly to a device
        // node" for reading the zero device. Only `of=` (and the value
        // operands below) name something `dd` can destroy.
        if program_name == "dd"
            && target
                .text
                .split_once('=')
                .is_some_and(|(key, _)| key == "if")
        {
            continue;
        }
        // `dd`-style `key=value` operands hide the path from a naive scan.
        let raw = target
            .text
            .split_once('=')
            .filter(|(key, _)| matches!(*key, "of" | "if" | "seek" | "conv"))
            .map(|(_, value)| value)
            .unwrap_or(&target.text);
        let expanded = paths::expand(raw, ctx);
        if let Some(finding) = paths::classify_target(&expanded, raw, recursive, ctx) {
            findings.push(finding);
        }
    }
}

#[cfg(test)]
mod table_ownership_tests;
