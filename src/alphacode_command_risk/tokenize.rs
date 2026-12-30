//! Minimal shell tokenizer, tuned for risk analysis rather than execution.
//!
//! This deliberately does not implement POSIX shell. It implements just enough
//! to answer "which words are targets of a destructive command", and it is
//! written to **fail loud rather than quiet**: when it cannot understand
//! something it marks the segment as opaque so the caller escalates.
//!
//! Command substitution is the one piece of shell structure it does
//! track: inside `$(...)` or backticks, spaces and operator characters
//! are word content, not syntax. Without that, a word like
//! `out_$(date +%s).html` split at the space inside the substitution,
//! and the truncated fragment — not the path the command actually
//! writes — was graded as the destructive target.

/// One shell word plus the classification bits the assessor needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub text: String,
    /// True when this segment's stdin comes from a pipe, so its operands are
    /// partly supplied at runtime by the previous command.
    pub receives_pipe: bool,
    /// True for `>` / `>|` redirect destinations, which are truncated on open.
    pub is_truncating_redirect_target: bool,
    /// True for `>>` append-redirect destinations. Appending does not
    /// truncate, but it still writes: `echo x >> /etc/passwd` or
    /// `>> ~/.ssh/authorized_keys` is a persistence primitive, so the
    /// destination is graded like any other write target.
    pub is_append_redirect_target: bool,
    /// True for control operators like `&&`, which are never path targets.
    pub is_operator: bool,
    /// True when any part of this word was quoted in the original command.
    ///
    /// Quotes are resolved into `text`, so `grep -rn "sh" src/` and
    /// `grep -rn sh src/` are indistinguishable from `text` alone. That is
    /// correct for path comparison (`rm "$HOME"` must equal `rm $HOME`) but
    /// wrong for deciding whether a word is *executed*: a shell name inside a
    /// quoted argument is data -- a grep pattern, a commit message, an `echo`
    /// body -- and never becomes a program. Recorded separately so both
    /// questions can be answered from one tokenization.
    pub was_quoted: bool,
}

impl Token {
    pub(super) fn word(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            receives_pipe: false,
            is_truncating_redirect_target: false,
            is_append_redirect_target: false,
            is_operator: false,
            was_quoted: false,
        }
    }

    /// The command name without its directory, so `/bin/rm` and
    /// `C:\Windows\System32\cmd.exe` both match `rm` / `cmd.exe`.
    ///
    /// Splits on both separators: on Windows a fully-qualified program path
    /// uses `\`, and splitting only on `/` would leave the whole path as the
    /// "name", so `C:\Windows\System32\cmd.exe /c del ...` would never be
    /// recognized as a shell invocation.
    ///
    /// Lowercased. Every list this feeds (`DESTRUCTIVE_COMMANDS`,
    /// `SHELL_COMMANDS`, `WRAPPER_COMMANDS`, `CONDITIONALLY_DESTRUCTIVE`) is
    /// written in lowercase, and the lookup is a plain `contains` on `&str`.
    /// Windows command resolution is case-insensitive, so without this
    /// `DeL /f /s /q C:\Users` and `RM -RF ~` matched nothing and classified as
    /// `Safe`. Downstream path comparison already normalises case separately
    /// (`normalize_for_compare`), so folding it here does not affect operands.
    pub fn basename(&self) -> String {
        self.text
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&self.text)
            .to_ascii_lowercase()
    }

    /// Whether this token is a redirect destination (truncating or append),
    /// i.e. a write target rather than an operand of the program.
    pub fn is_redirect_target(&self) -> bool {
        self.is_truncating_redirect_target || self.is_append_redirect_target
    }

    /// Whether this token is a portable `-x` flag rather than an operand.
    /// Windows slash switches are interpreted by [`Self::is_flag_for`], which
    /// needs the command name to avoid treating POSIX paths like `/etc` or `/c`
    /// as flags.
    pub fn is_flag(&self) -> bool {
        self.text.starts_with('-') && self.text.len() > 1
    }

    /// Whether this token is a flag for `program_name`.
    ///
    /// Only commands whose Windows syntax actually uses `/x` switches accept
    /// them. Context matters: `/c` is a `cmd.exe` option, but a path to the C:
    /// drive in Git Bash and must remain a target to `rm`.
    pub fn is_flag_for(&self, program_name: &str) -> bool {
        if self.is_flag() {
            return true;
        }
        let Some(switch) = self.text.strip_prefix('/') else {
            return false;
        };
        if switch.len() != 1 || !switch.as_bytes()[0].is_ascii_alphabetic() {
            return false;
        }
        let switch = char::from(switch.as_bytes()[0].to_ascii_lowercase());
        match program_name.to_ascii_lowercase().as_str() {
            "cmd" | "cmd.exe" => matches!(
                switch,
                'a' | 'c' | 'd' | 'e' | 'f' | 'k' | 'q' | 's' | 'u' | 'v'
            ),
            "del" | "erase" => matches!(switch, 'a' | 'f' | 'p' | 'q' | 's'),
            "rd" | "rmdir" => matches!(switch, 'q' | 's'),
            "diskpart" => switch == 's',
            "format" => matches!(switch, 'q' | 'u' | 'x'),
            _ => false,
        }
    }

    /// Whether this portable flag requests recursion, including bundles like
    /// `-rf` and `--recursive`.
    pub fn is_recursive_flag(&self) -> bool {
        if !self.is_flag() {
            return false;
        }
        if self.text.starts_with("--") {
            return self.text == "--recursive";
        }
        self.text.contains('r') || self.text.contains('R')
    }

    /// Whether this token requests recursion for a command, including `rd /s`.
    pub fn is_recursive_flag_for(&self, program_name: &str) -> bool {
        self.is_recursive_flag()
            || (self.text.eq_ignore_ascii_case("/s")
                && matches!(
                    program_name.to_ascii_lowercase().as_str(),
                    "del" | "erase" | "rd" | "rmdir"
                ))
    }
}

/// Characters that separate one command from the next.
///
/// `&` belongs here: it is cmd.exe's and POSIX's "run this after that" operator
/// and was missing, so `echo hi & del /f /s /q C:\Users\x` was analysed as a
/// single segment whose program was `echo`. `&&` is a separate token (see the
/// tokenizer) and still matches its own entry.
const SEGMENT_SEPARATORS: &[&str] = &["&&", "||", "&", ";", "|", "\n"];

/// Split a command line into individual command segments, each tokenized.
///
/// `rm -rf a && rm -rf b` yields two segments so both are assessed. Without
/// this, chaining would be a trivial bypass.
pub fn split_segments(command: &str) -> Vec<Vec<Token>> {
    let tokens = tokenize(command);
    let mut segments = Vec::new();
    let mut current = Vec::new();

    let mut next_receives_pipe = false;
    for token in tokens {
        if token.is_operator && SEGMENT_SEPARATORS.contains(&token.text.as_str()) {
            if !current.is_empty() {
                segments.push(std::mem::take(&mut current));
            }
            // The command after `|` consumes the previous one's output as
            // operands, which this parser cannot see (#604 review).
            next_receives_pipe = token.text == "|";
            continue;
        }
        let mut token = token;
        token.receives_pipe = next_receives_pipe;
        current.push(token);
    }
    if !current.is_empty() {
        segments.push(current);
    }
    segments
}

/// Tokenize a command line, resolving quotes so `rm "$HOME"` and `rm $HOME`
/// produce the same target text.
///
/// Note the asymmetry with a real shell: we intentionally keep `$VAR` intact
/// rather than expanding it, and the path layer treats an unexpanded variable
/// as unknown-and-therefore-risky.
pub fn tokenize(command: &str) -> Vec<Token> {
    let mut tokens: Vec<Token> = Vec::new();
    let mut current = String::new();
    let mut has_content = false;
    // Set whenever a quote is seen for the word being accumulated; stamped onto
    // the token at flush time.
    let mut quoted = false;
    let mut chars = command.chars().peekable();
    let mut pending_redirect = false;
    let mut pending_append_redirect = false;
    // Depth of `$(` nesting and whether the cursor is inside backticks.
    // While either is active, whitespace and operator characters belong
    // to the word being accumulated. An unbalanced `$(` simply leaves
    // the rest of the line as one opaque word, which the path layer
    // grades as a runtime-computed target — fail loud, as designed.
    let mut substitution_depth: usize = 0;
    let mut in_backticks = false;

    macro_rules! flush {
        () => {
            if has_content {
                let mut token = Token::word(std::mem::take(&mut current));
                #[allow(unused_assignments)]
                {
                    if pending_redirect {
                        token.is_truncating_redirect_target = true;
                        pending_redirect = false;
                    }
                    if pending_append_redirect {
                        token.is_append_redirect_target = true;
                        pending_append_redirect = false;
                    }
                    token.was_quoted = quoted;
                    quoted = false;
                    has_content = false;
                }
                tokens.push(token);
            }
        };
    }

    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                has_content = true;
                quoted = true;
                for q in chars.by_ref() {
                    if q == '\'' {
                        break;
                    }
                    current.push(q);
                }
            }
            '"' => {
                has_content = true;
                quoted = true;
                while let Some(q) = chars.next() {
                    if q == '"' {
                        break;
                    }
                    if q == '\\'
                        && let Some(&next) = chars.peek()
                        && matches!(next, '"' | '\\' | '$' | '`')
                    {
                        current.push(next);
                        chars.next();
                        continue;
                    }
                    current.push(q);
                }
            }
            '\\' => {
                // A backslash is an escape character in POSIX shells, but it is
                // the *path separator* on Windows. Treating every `\` as an
                // escape mangled `C:\Windows\System32` into
                // `C:WindowsSystem32`, so the protected-path check never
                // matched a Windows path and `rm -rf C:\Windows` sailed
                // through. Escape only the characters POSIX actually escapes
                // (mirroring the double-quoted branch above); otherwise keep
                // the backslash as part of the path.
                match chars.peek() {
                    Some(&next) if matches!(next, '"' | '\\' | '$' | '`') => {
                        has_content = true;
                        current.push(next);
                        chars.next();
                    }
                    _ => {
                        if has_content || !current.is_empty() {
                            has_content = true;
                        }
                        current.push('\\');
                    }
                }
            }
            ' ' | '\t' => {
                if substitution_depth > 0 || in_backticks {
                    has_content = true;
                    current.push(c);
                } else {
                    flush!()
                }
            }
            '\n' | ';' => {
                if substitution_depth > 0 || in_backticks {
                    has_content = true;
                    current.push(c);
                } else {
                    flush!();
                    let mut op = Token::word(c.to_string());
                    op.is_operator = true;
                    tokens.push(op);
                }
            }
            '&' if substitution_depth == 0 && !in_backticks && chars.peek() == Some(&'>') => {
                // `&>file` / `&>>file` redirect both streams to a file; the
                // `&` is part of the redirect, not a command separator.
                flush!();
                chars.next();
                if chars.peek() == Some(&'>') {
                    chars.next();
                    pending_append_redirect = true;
                } else {
                    if chars.peek() == Some(&'|') {
                        chars.next();
                    }
                    pending_redirect = true;
                }
            }
            '&' | '|' => {
                if substitution_depth > 0 || in_backticks {
                    has_content = true;
                    current.push(c);
                } else {
                    flush!();
                    let mut text = c.to_string();
                    if chars.peek() == Some(&c) {
                        text.push(c);
                        chars.next();
                    }
                    let mut op = Token::word(text);
                    op.is_operator = true;
                    tokens.push(op);
                }
            }
            '$' => {
                has_content = true;
                current.push('$');
                if chars.peek() == Some(&'(') {
                    chars.next();
                    current.push('(');
                    substitution_depth += 1;
                }
            }
            '`' => {
                has_content = true;
                in_backticks = !in_backticks;
                current.push('`');
            }
            '(' => {
                has_content = true;
                if substitution_depth > 0 {
                    substitution_depth += 1;
                }
                current.push('(');
            }
            ')' => {
                has_content = true;
                substitution_depth = substitution_depth.saturating_sub(1);
                current.push(')');
            }
            '>' if substitution_depth > 0 || in_backticks => {
                has_content = true;
                current.push('>');
            }
            '>' => {
                // An all-digits word immediately before `>` is the redirect's
                // own descriptor number (`2>file`), not an operand. Pushing it
                // as a word graded the literal `2` as a path target whenever
                // the segment contained any redirect at all: `readlink -f
                // /c/Users/me/x.pdf 2>/dev/null` was reported as a write to
                // `<cwd>\2`, which is catastrophic when the session working
                // directory sits under a protected root.
                let fd_number_prefix = has_content
                    && !current.is_empty()
                    && current.chars().all(|c| c.is_ascii_digit());
                if fd_number_prefix {
                    current.clear();
                    has_content = false;
                    quoted = false;
                } else {
                    flush!();
                }
                // `2>&1` duplicates an open descriptor and writes to no file.
                // The `&` belongs to the redirect rather than separating
                // commands, and the destination descriptor is data. Without
                // this, `cmd 2>&1 | head` split at the `&`, and the lone `1`
                // was flagged as a truncating redirect target — resolved
                // against the working directory it became `C:\WINDOWS\
                // system32\1`, the exact "protected path" denial reported
                // from a session whose cwd was System32.
                if chars.peek() == Some(&'&') {
                    chars.next();
                    while let Some(&next) = chars.peek() {
                        if next.is_ascii_digit() || next == '-' {
                            chars.next();
                        } else {
                            break;
                        }
                    }
                } else if chars.peek() == Some(&'>') {
                    // `>>` appends rather than truncating, but the
                    // destination is still written to, so it is graded as a
                    // write target (appending to a system or credential
                    // file is persistence, not a harmless log line).
                    chars.next();
                    pending_append_redirect = true;
                } else {
                    if chars.peek() == Some(&'|') {
                        chars.next();
                    }
                    pending_redirect = true;
                }
            }
            '<' => {
                if substitution_depth > 0 || in_backticks {
                    has_content = true;
                    current.push('<');
                } else if chars.peek() == Some(&'<') {
                    chars.next();
                    if chars.peek() == Some(&'<') {
                        // `<<<` is a here-string: its word stays on the same
                        // line and is an ordinary operand, not a heredoc body.
                        // Treating it as a heredoc would swallow the rest of
                        // the command looking for a terminator that never
                        // comes.
                        chars.next();
                        flush!();
                    } else {
                        // A heredoc: `<<` or `<<-`. Its body is *stdin data*,
                        // not shell — with one exception: when the command
                        // consuming it is a shell or interpreter (`bash
                        // <<EOF`, `python <<EOF`), the body is a program and
                        // must still be assessed. Skipping it unconditionally
                        // would have removed a real detection path.
                        let strip_tabs = if chars.peek() == Some(&'-') {
                            chars.next();
                            true
                        } else {
                            false
                        };
                        flush!();
                        if !heredoc_feeds_an_interpreter(&tokens) {
                            skip_heredoc_body(&mut chars, strip_tabs);
                            // The terminator line ends the command in a real
                            // shell; the newline that followed it was consumed
                            // with the body. Without re-emitting a separator,
                            // `cat <<EOF ... EOF\nrm -rf x` would tokenize the
                            // trailing command into the *same* segment, hidden
                            // behind `cat`.
                            let mut op = Token::word("\n");
                            op.is_operator = true;
                            tokens.push(op);
                        }
                    }
                } else {
                    flush!()
                }
            }
            // `#` at the start of a word opens a comment running to the end of
            // the line; nothing inside it is a token. `foo#bar` keeps its `#`
            // because `has_content` is already set, matching POSIX.
            //
            // Without this the apostrophe in an ordinary comment — `# Check if
            // it's actually returning the page` — opened a quoted region that
            // swallowed the rest of the command and threw every later quote out
            // of sync. A quoted grep pattern was then split at its `>`, the
            // fragments were flagged as truncating redirect targets (which are
            // graded even for a read-only `grep`), and a harmless `grep -oP
            // '<meta[^>]*og:title[^>]*>'` came out as a protected-path
            // destruction. The desync also mis-stamps `was_quoted`, which the
            // hidden-verb scan trusts to tell an executed `sh` from a quoted
            // one.
            //
            // A dangling redirect flag is left alone rather than consumed:
            // `cmd > #f` is malformed shell, and treating `#f` as the write
            // target keeps it graded instead of dropping it.
            '#' if !has_content
                && current.is_empty()
                && !pending_redirect
                && !pending_append_redirect
                && substitution_depth == 0
                && !in_backticks =>
            {
                while let Some(&next) = chars.peek() {
                    if next == '\n' {
                        break;
                    }
                    chars.next();
                }
            }
            _ => {
                has_content = true;
                current.push(c);
            }
        }
    }
    flush!();

    tokens
}

/// Whether a heredoc's body feeds a shell or interpreter, in which case the
/// body is a program rather than data and must stay in the token stream.
///
/// Conservative on purpose: it looks at the program words already collected in
/// the current segment plus the word being built. A false positive only costs
/// the old behaviour (the body is tokenized), while a false negative would
/// skip genuine interpreter input.
fn heredoc_feeds_an_interpreter(tokens: &[Token]) -> bool {
    tokens.iter().any(|token| {
        let name = token.basename();
        crate::alphacode_command_risk::SHELL_COMMANDS.contains(&name.as_str())
            || matches!(
                name.as_str(),
                "python"
                    | "python3"
                    | "python2"
                    | "perl"
                    | "ruby"
                    | "node"
                    | "nodejs"
                    | "php"
                    | "lua"
                    | "osascript"
                    | "awk"
                    | "gawk"
            )
    })
}

/// Consume a heredoc body from the character stream.
///
/// Called with the cursor just past the `<<` (and any `-`). Reads the
/// delimiter word from the remainder of the current line — the delimiter is
/// the next word, optionally quoted (`<<'EOF'`, `<<"EOF"`, `<<\EOF`) — then
/// discards every following line until one whose entire content (after
/// stripping a leading tab for `<<-`) equals that delimiter.
///
/// This is intentionally forgiving. If no delimiter word can be read, or the
/// terminator never appears, the rest of the stream is consumed rather than
/// mis-parsed as shell. Consuming too much can only make the analyser *less*
/// certain about a later command on the same line — which the opaque-path
/// machinery already fails loud on — whereas consuming too little is the
/// false-positive flood this exists to stop. Either way, nothing inside a
/// heredoc body is ever treated as a redirect target or an operand.
///
/// Multiple heredocs always appear on one line (`cat <<A <<B`); the shell
/// collects their bodies in order. The first body's terminator is where this
/// returns, so the second heredoc's `<<B` is skipped along with the first
/// body — acceptable, since a second heredoc on the same line is rare and the
/// worst case is a later command being graded opaque.
fn skip_heredoc_body(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, strip_tabs: bool) {
    // Read the delimiter from the rest of the current line.
    let mut delimiter = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    while let Some(&c) = chars.peek() {
        match c {
            '\n' => break,
            '\'' | '"' if quote.is_none() && !started => {
                quote = Some(c);
                started = true;
                chars.next();
            }
            '\'' | '"' if quote == Some(c) => {
                quote = None;
                chars.next();
            }
            '\\' => {
                chars.next();
                if let Some(&next) = chars.peek() {
                    delimiter.push(next);
                    chars.next();
                    started = true;
                }
            }
            ' ' | '\t' if quote.is_none() => {
                if started {
                    // Whitespace ends an unquoted delimiter.
                    break;
                }
                chars.next();
            }
            _ => {
                delimiter.push(c);
                chars.next();
                started = true;
            }
        }
    }
    if delimiter.is_empty() {
        // Malformed (`<< ` at end of input): nothing to match, so leave the
        // remaining stream alone rather than swallow real commands.
        return;
    }
    // A newline separates the delimiter from the body; if the line simply
    // ended the heredoc still begins on the next line, so consume it.
    if chars.peek() == Some(&'\n') {
        chars.next();
    }
    // Discard body lines until the terminator.
    let mut line = String::new();
    for c in chars.by_ref() {
        if c == '\n' {
            let candidate = if strip_tabs {
                line.trim_start_matches('\t')
            } else {
                line.as_str()
            };
            if candidate.trim_end_matches('\r') == delimiter {
                return;
            }
            line.clear();
        } else {
            line.push(c);
        }
    }
    // Unterminated heredoc: the whole remainder was the body (already
    // consumed). Nothing further to do.
}

#[cfg(test)]
#[path = "tokenize_tests.rs"]
mod tokenize_tests;
