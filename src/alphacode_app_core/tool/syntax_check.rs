//! Cheap post-edit syntax validation.
//!
//! Edit/write used to return only a diff, so a broken edit (unbalanced
//! brace, invalid JSON) was indistinguishable from a good one until a
//! build happened to run — often several turns later, with the model
//! building on top of the breakage. This module runs a bounded,
//! in-process check on the new content and returns a warning string to
//! append to the tool result. It never blocks or reverts the write: the
//! caller asked for those bytes, and a warning they can act on beats a
//! refusal they have to fight.
//!
//! Two tiers, both high-confidence only — a false "broken" warning
//! costs more trust than a missed one:
//! - Real parsers where one is already a dependency: JSON, JSONL,
//!   TOML, YAML (multi-document aware).
//! - A delimiter scanner for brace languages: mismatched closers,
//!   unclosed openers at EOF, unterminated strings/comments. It models
//!   comments, strings, char/rune literals, Rust raw strings, JS
//!   template literals and regex literals, Python triple-quoted
//!   strings. Constructs it cannot model (PHP heredocs / mixed HTML,
//!   JSX text, Swift raw strings) bail out with `None` — "not checked"
//!   rather than a guess.
//!
//! Bounded: content over [`MAX_CHECK_BYTES`] is not checked, and the
//! scan is a single linear pass with no subprocess and no allocation
//! proportional to anything but nesting depth.

use std::path::Path;

/// Files larger than this are not syntax-checked on edit. The check is
/// a courtesy signal on the edit path, not a build step; a multi-MB
/// generated file should not tax every edit.
pub(super) const MAX_CHECK_BYTES: usize = 256 * 1024;

/// Warning for `after`, noting when the identical problem already
/// existed in `before` (so a pre-broken file does not blame this edit).
/// `before` is `None` when the previous content is unknown (new file,
/// append, oversized snapshot).
pub(super) fn syntax_warning_after(
    path: &Path,
    before: Option<&str>,
    after: &str,
) -> Option<String> {
    let problem = syntax_problem(path, after)?;
    let pre_existing = before
        .and_then(|before| syntax_problem(path, before))
        .is_some_and(|prior| prior == problem);
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    Some(if pre_existing {
        format!(
            "\nsyntax-check: {name} still does not parse after this change ({problem}); \
             the same problem existed before it. Fix it before building on this file."
        )
    } else {
        format!(
            "\nsyntax-check: {name} may be broken after this change — {problem}. \
             Fix this before building on it; do not assume the edit is valid."
        )
    })
}

/// The first syntax problem found, as a short human line, or `None`
/// when the content parses / the language is not checked / a construct
/// the scanner cannot model was hit.
pub(super) fn syntax_problem(path: &Path, content: &str) -> Option<String> {
    if content.len() > MAX_CHECK_BYTES || content.trim().is_empty() {
        return None;
    }
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())?;
    match ext.as_str() {
        "json" => serde_json::from_str::<serde_json::Value>(content)
            .err()
            .map(|error| format!("invalid JSON at line {}: {}", error.line(), error)),
        "jsonl" | "ndjson" => content.lines().enumerate().find_map(|(index, line)| {
            let line = line.trim();
            if line.is_empty() {
                return None;
            }
            serde_json::from_str::<serde_json::Value>(line)
                .err()
                .map(|error| format!("invalid JSON on line {}: {}", index + 1, error))
        }),
        "toml" => toml::from_str::<toml::Value>(content)
            .err()
            .map(|error| format!("invalid TOML: {}", first_line(&error.to_string()))),
        "yaml" | "yml" => {
            // Multi-document streams (k8s manifests) are valid YAML;
            // check every document instead of failing on the second.
            for document in serde_yaml::Deserializer::from_str(content) {
                if let Err(error) = serde_yaml::Value::deserialize(document) {
                    return Some(format!("invalid YAML: {}", first_line(&error.to_string())));
                }
            }
            None
        }
        _ => {
            let lang = Lang::for_extension(&ext)?;
            scan_delimiters(content, lang)
        }
    }
}

use serde::Deserialize as _;

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or(text).trim()
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Lang {
    /// `//` line comments (vs `#` when false and `hash_comment` set).
    slash_comment: bool,
    hash_comment: bool,
    /// Block comments nest (Rust, Kotlin, Scala, Swift).
    nested_block: bool,
    /// `'…'` is a string (JS/PHP/CSS/Python) rather than a char literal.
    single_string: bool,
    /// `'…'` char/rune literal with lifetime-like lookalikes (Rust/Go/C…).
    char_literal: bool,
    /// Double-quoted strings may span lines (Rust/PHP).
    multiline_double: bool,
    /// Backtick template literals with `${}` interpolation (JS family).
    template: bool,
    /// Backtick raw strings, no escapes, multiline (Go).
    backtick_raw: bool,
    /// Regex literals exist and must not be scanned as code (JS family).
    regex: bool,
    /// Rust raw strings `r#"…"#` and byte strings.
    rust_raw: bool,
    /// Triple-quoted strings (Python `'''`/`"""`, Java/Kotlin/Swift/C# `"""`).
    triple_double: bool,
    triple_single: bool,
    /// Python: `#` comments, `r"…"` raw prefixes, no block comments.
    python: bool,
    /// Bail out entirely on constructs this scanner cannot model.
    bail_php_mixed: bool,
    bail_swift_raw: bool,
    /// C++ raw strings `R"delim(…)delim"`.
    cpp_raw: bool,
}

impl Lang {
    fn for_extension(ext: &str) -> Option<Lang> {
        let base = Lang {
            slash_comment: true,
            hash_comment: false,
            nested_block: false,
            single_string: false,
            char_literal: true,
            multiline_double: false,
            template: false,
            backtick_raw: false,
            regex: false,
            rust_raw: false,
            triple_double: false,
            triple_single: false,
            python: false,
            bail_php_mixed: false,
            bail_swift_raw: false,
            cpp_raw: false,
        };
        Some(match ext {
            "rs" => Lang {
                nested_block: true,
                multiline_double: true,
                rust_raw: true,
                ..base
            },
            // jsx/tsx deliberately absent: JSX text carries apostrophes
            // and braces that are not code, and a scanner that cannot
            // tell text from code would false-warn on valid files.
            "js" | "mjs" | "cjs" | "ts" | "mts" | "cts" => Lang {
                single_string: true,
                char_literal: false,
                template: true,
                regex: true,
                ..base
            },
            "go" => Lang {
                backtick_raw: true,
                ..base
            },
            "java" => Lang {
                triple_double: true,
                ..base
            },
            "cs" => Lang {
                triple_double: true,
                ..base
            },
            "kt" | "kts" | "scala" => Lang {
                nested_block: true,
                triple_double: true,
                ..base
            },
            "swift" => Lang {
                nested_block: true,
                triple_double: true,
                char_literal: false,
                bail_swift_raw: true,
                ..base
            },
            "c" | "h" => base,
            "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => Lang {
                cpp_raw: true,
                ..base
            },
            "php" => Lang {
                hash_comment: true,
                single_string: true,
                char_literal: false,
                multiline_double: true,
                bail_php_mixed: true,
                ..base
            },
            "css" | "scss" | "less" => Lang {
                single_string: true,
                char_literal: false,
                multiline_double: false,
                ..base
            },
            "py" | "pyw" => Lang {
                slash_comment: false,
                hash_comment: true,
                single_string: true,
                char_literal: false,
                triple_double: true,
                triple_single: true,
                python: true,
                ..base
            },
            _ => return None,
        })
    }
}

enum Frame {
    Delim(u8, usize),
    /// Inside a JS `${ … }`: the matching `}` returns to the template.
    TemplateExpr(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Code,
    Template,
}

/// Single linear delimiter scan. Returns the first problem, or `None`
/// when balanced or when an unmodelled construct forces a bail-out.
fn scan_delimiters(content: &str, lang: Lang) -> Option<String> {
    if lang.bail_php_mixed && (content.contains("?>") || content.contains("<<<")) {
        return None;
    }
    if lang.bail_swift_raw && content.contains("\\(") {
        // Swift string interpolation can nest quoted strings inside
        // `\(…)`; the flat string skip cannot model that.
        return None;
    }
    let bytes = content.as_bytes();
    let mut stack: Vec<Frame> = Vec::new();
    let mut mode = Mode::Code;
    let mut template_start_line = 1usize;
    let mut line = 1usize;
    let mut i = 0usize;
    // For the JS regex-vs-division call: last significant code char and
    // last identifier word.
    let mut last_significant: Option<u8> = None;
    let mut last_word = String::new();

    let problem = |message: String| Some(message);

    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if mode == Mode::Template {
            match byte {
                b'\\' => {
                    i += 2;
                    continue;
                }
                b'`' => {
                    mode = Mode::Code;
                    last_significant = Some(b'`');
                    last_word.clear();
                    i += 1;
                    continue;
                }
                b'$' if bytes.get(i + 1) == Some(&b'{') => {
                    stack.push(Frame::TemplateExpr(line));
                    mode = Mode::Code;
                    last_significant = Some(b'{');
                    last_word.clear();
                    i += 2;
                    continue;
                }
                _ => {
                    i += 1;
                    continue;
                }
            }
        }

        // Comments.
        if lang.slash_comment && byte == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i = skip_to_newline(bytes, i);
            continue;
        }
        if lang.hash_comment && byte == b'#' && !lang.slash_comment {
            i = skip_to_newline(bytes, i);
            continue;
        }
        if lang.hash_comment && lang.slash_comment && byte == b'#' {
            // PHP `#` comment (but not the `#[` attribute in PHP 8).
            if bytes.get(i + 1) != Some(&b'[') {
                i = skip_to_newline(bytes, i);
                continue;
            }
        }
        if !lang.python && byte == b'/' && bytes.get(i + 1) == Some(&b'*') {
            match skip_block_comment(bytes, i, lang.nested_block) {
                Some((next, newlines)) => {
                    line += newlines;
                    i = next;
                    continue;
                }
                None => {
                    return problem(format!(
                        "unterminated block comment starting at line {line}"
                    ));
                }
            }
        }

        // Rust raw / byte strings, C++ raw strings: the prefix letter
        // is consumed as code, the string body must not be scanned.
        if lang.rust_raw
            && (byte == b'r' || byte == b'b')
            && !prev_is_ident(bytes, i)
            && let Some(skip) = skip_rust_raw_string(bytes, i)
        {
            match skip {
                Skip::Done(next) => {
                    line += count_newlines(&bytes[i..next]);
                    i = next;
                    last_significant = Some(b'"');
                    last_word.clear();
                    continue;
                }
                _ => {
                    return problem(format!("unterminated raw string starting at line {line}"));
                }
            }
        }
        if lang.cpp_raw && byte == b'R' && bytes.get(i + 1) == Some(&b'"') {
            match skip_cpp_raw_string(bytes, i) {
                Some(Skip::Done(next)) => {
                    line += count_newlines(&bytes[i..next]);
                    i = next;
                    last_significant = Some(b'"');
                    last_word.clear();
                    continue;
                }
                Some(_) => {
                    return problem(format!("unterminated raw string starting at line {line}"));
                }
                None => return None, // unmodelled shape; do not guess
            }
        }
        if lang.bail_swift_raw && byte == b'#' && bytes.get(i + 1) == Some(&b'"') {
            return None;
        }

        // Strings.
        if byte == b'"' || (lang.single_string && byte == b'\'') {
            let triple =
                (byte == b'"' && lang.triple_double) || (byte == b'\'' && lang.triple_single);
            if triple && bytes[i..].starts_with(&[byte, byte, byte]) {
                match skip_triple_quoted(bytes, i, byte, lang.python) {
                    Some(next) => {
                        line += count_newlines(&bytes[i..next]);
                        i = next;
                        last_significant = Some(byte);
                        last_word.clear();
                        continue;
                    }
                    None => {
                        return problem(format!(
                            "unterminated triple-quoted string starting at line {line}"
                        ));
                    }
                }
            }
            let multiline = lang.multiline_double && byte == b'"';
            let raw_prefix = lang.python
                && i > 0
                && matches!(bytes[i - 1], b'r' | b'R')
                && !prev_is_ident(bytes, i - 1);
            match skip_quoted(bytes, i, byte, multiline, !raw_prefix) {
                Skip::Done(next) => {
                    line += count_newlines(&bytes[i..next]);
                    i = next;
                    last_significant = Some(byte);
                    last_word.clear();
                    continue;
                }
                Skip::Unterminated => {
                    return problem(format!("unterminated string starting at line {line}"));
                }
                Skip::Newline => {
                    return problem(format!(
                        "unterminated string at line {line} (newline inside a quoted string)"
                    ));
                }
            }
        }
        if lang.template && byte == b'`' {
            mode = Mode::Template;
            template_start_line = line;
            i += 1;
            continue;
        }
        if lang.backtick_raw && byte == b'`' {
            match bytes[i + 1..].iter().position(|b| *b == b'`') {
                Some(offset) => {
                    let next = i + 1 + offset + 1;
                    line += count_newlines(&bytes[i..next]);
                    i = next;
                    last_significant = Some(b'`');
                    last_word.clear();
                    continue;
                }
                None => {
                    return problem(format!("unterminated raw string starting at line {line}"));
                }
            }
        }
        // Char / rune literals vs lifetimes and labels.
        if lang.char_literal
            && byte == b'\''
            && let Some(next) = skip_char_literal(bytes, i)
        {
            i = next;
            last_significant = Some(b'\'');
            last_word.clear();
            continue;
        }
        if lang.char_literal && byte == b'\'' {
            // A lifetime/label: ordinary code, fall through.
        }

        // JS regex literals: only where a value can start, and only
        // when a closing slash exists on the same line — otherwise it
        // was division and the code after it must be scanned normally.
        if lang.regex
            && byte == b'/'
            && bytes.get(i + 1) != Some(&b'=')
            && regex_can_start(last_significant, &last_word)
            && let Some(next) = skip_regex_literal(bytes, i)
        {
            i = next;
            last_significant = Some(b'/');
            last_word.clear();
            continue;
        }

        match byte {
            b'(' | b'[' | b'{' => {
                stack.push(Frame::Delim(byte, line));
                last_significant = Some(byte);
                last_word.clear();
                i += 1;
            }
            b')' | b']' | b'}' => {
                match stack.pop() {
                    Some(Frame::TemplateExpr(_)) if byte == b'}' => {
                        mode = Mode::Template;
                    }
                    Some(Frame::Delim(open, _)) if matches_pair(open, byte) => {}
                    Some(Frame::Delim(open, open_line)) => {
                        return problem(format!(
                            "mismatched delimiter at line {line}: `{}` closes the `{}` opened at line {open_line}",
                            byte as char, open as char
                        ));
                    }
                    Some(Frame::TemplateExpr(open_line)) => {
                        return problem(format!(
                            "mismatched delimiter at line {line}: `{}` inside a template interpolation opened at line {open_line}",
                            byte as char
                        ));
                    }
                    None => {
                        return problem(format!(
                            "unmatched closing `{}` at line {line}",
                            byte as char
                        ));
                    }
                }
                last_significant = Some(byte);
                last_word.clear();
                i += 1;
            }
            _ => {
                if byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$' {
                    last_word.push(byte as char);
                    if last_word.len() > 16 {
                        last_word.remove(0);
                    }
                    last_significant = Some(byte);
                } else if !byte.is_ascii_whitespace() {
                    last_significant = Some(byte);
                    last_word.clear();
                }
                i += 1;
            }
        }
    }

    if mode == Mode::Template {
        return problem(format!(
            "unterminated template literal starting at line {template_start_line}"
        ));
    }
    match stack.last() {
        Some(Frame::Delim(open, open_line)) => problem(format!(
            "unclosed `{}` opened at line {open_line} ({} delimiter(s) still open at end of file)",
            *open as char,
            stack.len()
        )),
        Some(Frame::TemplateExpr(open_line)) => problem(format!(
            "unclosed template interpolation opened at line {open_line}"
        )),
        None => None,
    }
}

fn matches_pair(open: u8, close: u8) -> bool {
    matches!((open, close), (b'(', b')') | (b'[', b']') | (b'{', b'}'))
}

fn prev_is_ident(bytes: &[u8], i: usize) -> bool {
    i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_')
}

fn count_newlines(bytes: &[u8]) -> usize {
    bytes.iter().filter(|b| **b == b'\n').count()
}

fn skip_to_newline(bytes: &[u8], i: usize) -> usize {
    bytes[i..]
        .iter()
        .position(|b| *b == b'\n')
        .map_or(bytes.len(), |offset| i + offset)
}

/// Returns (index past `*/`, newlines crossed).
fn skip_block_comment(bytes: &[u8], start: usize, nested: bool) -> Option<(usize, usize)> {
    let mut depth = 1usize;
    let mut newlines = 0usize;
    let mut i = start + 2;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => newlines += 1,
            b'/' if nested && bytes.get(i + 1) == Some(&b'*') => {
                depth += 1;
                i += 1;
            }
            b'*' if bytes.get(i + 1) == Some(&b'/') => {
                depth -= 1;
                i += 1;
                if depth == 0 {
                    return Some((i + 1, newlines));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

enum Skip {
    Done(usize),
    Unterminated,
    Newline,
}

/// Skip a quoted string starting at `start` (the quote). `escapes`
/// false models Python raw strings.
fn skip_quoted(bytes: &[u8], start: usize, quote: u8, multiline: bool, escapes: bool) -> Skip {
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if escapes => {
                // A backslash-newline is a line continuation, legal
                // even in single-line strings.
                i += 2;
                continue;
            }
            b'\n' if !multiline => return Skip::Newline,
            byte if byte == quote => return Skip::Done(i + 1),
            _ => {}
        }
        i += 1;
    }
    Skip::Unterminated
}

fn skip_triple_quoted(bytes: &[u8], start: usize, quote: u8, python: bool) -> Option<usize> {
    let raw_prefix = python
        && start > 0
        && matches!(bytes[start - 1], b'r' | b'R')
        && !prev_is_ident(bytes, start - 1);
    let mut i = start + 3;
    while i < bytes.len() {
        if bytes[i] == b'\\' && !raw_prefix {
            i += 2;
            continue;
        }
        if bytes[i..].starts_with(&[quote, quote, quote]) {
            return Some(i + 3);
        }
        i += 1;
    }
    None
}

/// Rust `r"…"`, `r#"…"#`, `br#"…"#`. Returns index past the closer.
/// A plain `b"…"` byte string is left to the normal string path.
fn skip_rust_raw_string(bytes: &[u8], start: usize) -> Option<Skip> {
    let mut i = start;
    if bytes[i] == b'b' {
        i += 1;
        if bytes.get(i) != Some(&b'r') {
            return None;
        }
    }
    if bytes.get(i) != Some(&b'r') {
        return None;
    }
    i += 1;
    let hashes = bytes[i..].iter().take_while(|b| **b == b'#').count();
    i += hashes;
    if bytes.get(i) != Some(&b'"') {
        return None;
    }
    i += 1;
    while i < bytes.len() {
        if bytes[i] == b'"'
            && bytes[i + 1..]
                .iter()
                .take(hashes)
                .filter(|b| **b == b'#')
                .count()
                == hashes
        {
            return Some(Skip::Done(i + 1 + hashes));
        }
        i += 1;
    }
    Some(Skip::Unterminated)
}

/// C++ `R"delim(…)delim"`.
fn skip_cpp_raw_string(bytes: &[u8], start: usize) -> Option<Skip> {
    let mut i = start + 2;
    let delim_start = i;
    while i < bytes.len() && bytes[i] != b'(' {
        if bytes[i] == b'"' || bytes[i].is_ascii_whitespace() || i - delim_start > 16 {
            return None;
        }
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    let delim = &bytes[delim_start..i];
    i += 1;
    while i < bytes.len() {
        if bytes[i] == b')'
            && bytes[i + 1..].starts_with(delim)
            && bytes.get(i + 1 + delim.len()) == Some(&b'"')
        {
            return Some(Skip::Done(i + 1 + delim.len() + 1));
        }
        i += 1;
    }
    Some(Skip::Unterminated)
}

/// Char/rune literal at `start` (`'`): `'…'` with one char or an escape
/// sequence. Lifetimes (`'a`, `'static`) return `None`.
fn skip_char_literal(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    match bytes.get(i) {
        Some(b'\\') => {
            i += 1;
            // `\u{…}` (Rust) carries braces that are not delimiters.
            if bytes.get(i) == Some(&b'u') && bytes.get(i + 1) == Some(&b'{') {
                while i < bytes.len() && bytes[i] != b'}' {
                    i += 1;
                }
                i += 1;
            } else {
                // `\n`, `\'`, `\x41`, `\u0041`: consume to the quote.
                while i < bytes.len() && bytes[i] != b'\'' && bytes[i] != b'\n' {
                    i += 1;
                }
            }
        }
        Some(b'\'') | Some(b'\n') | None => return None,
        Some(_) => {
            // One Unicode scalar: skip its UTF-8 bytes.
            let width = utf8_width(bytes[i]);
            i += width;
        }
    }
    (bytes.get(i) == Some(&b'\'')).then_some(i + 1)
}

fn utf8_width(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first >> 5 == 0b110 {
        2
    } else if first >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

fn regex_can_start(last_significant: Option<u8>, last_word: &str) -> bool {
    match last_significant {
        None => true,
        Some(byte) if byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$' => matches!(
            last_word,
            "return"
                | "typeof"
                | "case"
                | "in"
                | "of"
                | "new"
                | "delete"
                | "void"
                | "instanceof"
                | "yield"
                | "await"
                | "do"
                | "else"
        ),
        // After a closer or a string/template/regex, `/` is division.
        Some(b')' | b']' | b'}' | b'"' | b'\'' | b'`' | b'/') => false,
        Some(_) => true,
    }
}

/// Regex literal at `start` (`/`): scan to the closing slash on the
/// same line, honouring escapes and `[...]` classes. `None` means no
/// same-line closer — it was division, not a regex.
fn skip_regex_literal(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    let mut in_class = false;
    if bytes.get(i) == Some(&b'/') {
        return None;
    }
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => return None,
            b'\\' => i += 1,
            b'[' => in_class = true,
            b']' => in_class = false,
            b'/' if !in_class => {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    i += 1; // flags
                }
                return Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn problem(name: &str, content: &str) -> Option<String> {
        syntax_problem(&PathBuf::from(name), content)
    }

    #[test]
    fn real_parsers_catch_data_files() {
        assert!(problem("a.json", "{\"a\": 1}").is_none());
        assert!(
            problem("a.json", "{\"a\": }")
                .unwrap()
                .contains("invalid JSON")
        );
        assert!(
            problem("a.jsonl", "{\"a\":1}\n{\"b\":}\n")
                .unwrap()
                .contains("line 2")
        );
        assert!(problem("a.toml", "a = 1\n").is_none());
        assert!(
            problem("a.toml", "a = \n")
                .unwrap()
                .contains("invalid TOML")
        );
        assert!(
            problem("a.yaml", "a: 1\n---\nb: 2\n").is_none(),
            "multi-doc YAML is valid"
        );
        assert!(
            problem("a.yaml", "a: [1,\n")
                .unwrap()
                .contains("invalid YAML")
        );
        // JSONC is not strict JSON; not checked rather than false-warned.
        assert!(problem("a.jsonc", "{\"a\": 1,}").is_none());
        assert!(
            problem("a.md", "{ unbalanced").is_none(),
            "unknown language unchecked"
        );
    }

    #[test]
    fn rust_delimiters_strings_lifetimes_and_raw_strings() {
        assert!(problem("a.rs", "fn f<'a>(x: &'a str) -> &'a str { x }\n").is_none());
        assert!(problem("a.rs", "fn f() { let s = \"}\"; let c = '}'; /* } */ }\n").is_none());
        assert!(problem("a.rs", "fn f() { let s = r#\"}\"#; }\n").is_none());
        assert!(problem("a.rs", "fn f() { let s = \"multi\nline\"; }\n").is_none());
        let broken = problem("a.rs", "fn f() {\n    if true {\n}\n").unwrap();
        assert!(broken.contains("unclosed"), "{broken}");
        let mismatched = problem("a.rs", "fn f() { let x = (1]; }\n").unwrap();
        assert!(mismatched.contains("mismatched"), "{mismatched}");
        assert!(
            problem("a.rs", "fn f() { let s = \"oops; }\n")
                .unwrap()
                .contains("unterminated string")
        );
    }

    #[test]
    fn js_templates_regex_and_division() {
        assert!(problem("a.ts", "const s = `a ${ {b: 1}.b } }`;\n").is_none());
        assert!(problem("a.js", "const re = /}/g; const q = a / b / c;\n").is_none());
        assert!(problem("a.js", "if (/^\\//.test(s)) { f(); }\n").is_none());
        assert!(problem("a.js", "const s = 'it\\'s {';\n").is_none());
        assert!(
            problem("a.js", "function f() {\n")
                .unwrap()
                .contains("unclosed")
        );
        assert!(
            problem("a.jsx", "const x = <p>don't {name}</p>;\n").is_none(),
            "jsx unchecked"
        );
    }

    #[test]
    fn python_and_go_and_php() {
        assert!(problem("a.py", "def f():\n    return {'a': \"}\"}\n").is_none());
        assert!(problem("a.py", "s = '''}'''\n# }\n").is_none());
        assert!(
            problem("a.py", "def f():\n    return 1 +\n").is_none(),
            "brackets balance; grammar not checked"
        );
        assert!(problem("a.py", "x = (1\n").unwrap().contains("unclosed"));
        assert!(problem("a.go", "package p\nvar s = `}`\nvar r = '}'\n").is_none());
        assert!(
            problem("a.php", "<?php echo \"}\"; ?>html {").is_none(),
            "mixed php unchecked"
        );
        assert!(problem("a.php", "<?php function f() { return 1; }\n").is_none());
    }

    #[test]
    fn warning_names_file_and_pre_existing_state() {
        let path = PathBuf::from("src/lib.rs");
        let warning = syntax_warning_after(&path, Some("fn f() {}\n"), "fn f() {\n").unwrap();
        assert!(
            warning.contains("lib.rs") && warning.contains("may be broken"),
            "{warning}"
        );
        let warning = syntax_warning_after(&path, Some("fn f() {\n"), "fn f() {\n// x\n").unwrap();
        assert!(warning.contains("existed before"), "{warning}");
        assert!(syntax_warning_after(&path, None, "fn f() {}\n").is_none());
        // Bounded: oversized content is skipped, never scanned.
        let big = format!("fn f() {{ {}", " ".repeat(MAX_CHECK_BYTES));
        assert!(syntax_problem(&path, &big).is_none());
    }
}
