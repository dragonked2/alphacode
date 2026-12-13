//! A small JavaScript lexer, sufficient to read a client bundle.
//!
//! ## Why a lexer and not a regex
//!
//! Bundle mining used to be a sequence of regular expressions over the raw
//! source. That fails in ways that look like "the target has no endpoints":
//!
//! * A `'` inside a comment starts a phantom string that swallows the next
//!   thousand lines, so every endpoint after it disappears.
//! * A `/` is either division or the start of a regex literal; guessing wrong
//!   corrupts the rest of the file.
//! * A template literal's `${...}` is *code*, not text, so its interpolated
//!   identifiers get mined as if they were URL fragments.
//! * Minified bundles are one line, so any unterminated construct costs the
//!   entire bundle rather than one row.
//!
//! The observed cost was five hand-written patterns in five attempts, ~10k
//! tokens, and two hung commands, and it still ended without the endpoint list.
//! A lexer removes the guessing: comments and regex literals are consumed for
//! what they are, template substitutions are lexed as code, and every string is
//! returned as one token with its escapes resolved.
//!
//! ## Scope
//!
//! This does *not* parse JavaScript. It does not build an AST, does not resolve
//! scope, and cannot tell a URL from a message. It splits the source into
//! tokens well enough that string contents are exact, which is all the inventory
//! needs. Anything it cannot tokenize is skipped rather than guessed at, so a
//! malformed bundle yields fewer tokens instead of wrong ones.

use serde::{Deserialize, Serialize};

/// One token kind the inventory cares about.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Token {
    /// A resolved string literal. `value` has escapes decoded; `template` is
    /// true when it came from a backtick literal.
    Str {
        value: String,
        template: bool,
        /// Interpolated expressions found inside a template literal, flattened
        /// to their source text. Kept separate so `${API_BASE}/x` is reported as
        /// prefix `/x` plus identifier `API_BASE`, never as a literal `/x` that
        /// looks fetchable.
        placeholders: Vec<String>,
    },
    /// An identifier or keyword.
    Ident { value: String },
    /// A numeric literal (kept for completeness; unused by the inventory).
    Number { value: String },
    /// Punctuation (`{`, `)`, `=` ...), one entry per run of punctuation.
    Punct { value: String },
}

impl Token {
    /// The string this token holds, if it is a string literal.
    pub fn string_value(&self) -> Option<&str> {
        match self {
            Token::Str { value, .. } => Some(value),
            _ => None,
        }
    }

    /// Whether this token is a template literal.
    pub fn is_template(&self) -> bool {
        matches!(self, Token::Str { template: true, .. })
    }
}

/// Result of lexing one source file.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LexedBundle {
    pub tokens: Vec<Token>,
    /// Unterminated string/comment/template constructs. Non-zero means the input
    /// was truncated (a streaming read, a partial fetch) and the inventory is
    /// incomplete — reported rather than concealed.
    pub unterminated: usize,
}

impl LexedBundle {
    /// Every string literal value, in source order, with template literals
    /// optionally excluded.
    pub fn strings(&self, include_templates: bool) -> impl Iterator<Item = &str> {
        self.tokens.iter().filter_map(move |token| match token {
            Token::Str {
                value,
                template,
                placeholders,
            } => {
                if !include_templates && *template {
                    return None;
                }
                // A template whose entire content is one interpolation carries no
                // literal text of its own; skip it so `${x}` is not read as a URL.
                if *template && value.is_empty() && !placeholders.is_empty() {
                    return None;
                }
                Some(value.as_str())
            }
            _ => None,
        })
    }

    /// Every identifier, in source order.
    pub fn identifiers(&self) -> impl Iterator<Item = &str> {
        self.tokens.iter().filter_map(|token| match token {
            Token::Ident { value } => Some(value.as_str()),
            _ => None,
        })
    }

    /// Every placeholder expression captured from a template literal.
    pub fn placeholders(&self) -> impl Iterator<Item = &str> {
        self.tokens
            .iter()
            .filter_map(|token| match token {
                Token::Str { placeholders, .. } => Some(placeholders.iter()),
                _ => None,
            })
            .flatten()
            .map(String::as_str)
    }
}

/// Lex `source` into tokens.
///
/// Never fails: an unterminated construct ends that token and increments
/// [`LexedBundle::unterminated`], so a partial fetch still yields everything
/// lexed before the truncation point.
pub fn lex(source: &str) -> LexedBundle {
    let bytes: Vec<char> = source.chars().collect();
    let mut out = LexedBundle::default();
    let mut i = 0usize;
    // The last significant token decides whether `/` starts a regex or divides.
    let mut prev_significant: Option<char> = None;

    while i < bytes.len() {
        let c = bytes[i];
        match c {
            // Whitespace is not a token.
            '\u{FEFF}' | ' ' | '\t' | '\r' | '\n' => {
                i += 1;
            }
            // Line comment: ends at the newline. Consuming it is what stops a
            // stray apostrophe in prose from opening a phantom string.
            '/' if bytes.get(i + 1) == Some(&'/') => {
                i += 2;
                while i < bytes.len() && bytes[i] != '\n' {
                    i += 1;
                }
            }
            // Block comment. An unterminated one is a truncation signal.
            '/' if bytes.get(i + 1) == Some(&'*') => {
                i += 2;
                let mut closed = false;
                while i + 1 < bytes.len() {
                    if bytes[i] == '*' && bytes[i + 1] == '/' {
                        i += 2;
                        closed = true;
                        break;
                    }
                    i += 1;
                }
                if !closed {
                    out.unterminated += 1;
                    i = bytes.len();
                }
            }
            // Regex literal or division. The heuristic: a regex can only start
            // where a value cannot end, so an operator, an opening bracket, or
            // nothing preceding means regex; a closing bracket, identifier, or
            // number means division.
            '/' if regex_allowed_after(prev_significant) => {
                let start = i;
                i += 1;
                let mut in_class = false;
                let mut closed = false;
                while i < bytes.len() {
                    match bytes[i] {
                        '\\' => i += 1,
                        '[' => in_class = true,
                        ']' => in_class = false,
                        '/' if !in_class => {
                            i += 1;
                            closed = true;
                            break;
                        }
                        // A newline cannot appear inside a regex literal; treating
                        // it as a terminator prevents runaway consumption when the
                        // heuristic was wrong.
                        '\n' => break,
                        _ => {}
                    }
                    i += 1;
                }
                if !closed {
                    out.unterminated += 1;
                    i = i.max(start + 1);
                }
                // Flags.
                while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    i += 1;
                }
                prev_significant = Some('/');
            }
            // A division operator, not the start of a regex.
            '/' => {
                out.tokens.push(Token::Punct { value: "/".into() });
                prev_significant = Some('/');
                i += 1;
            }
            '\'' | '"' => {
                let quote = c;
                i += 1;
                let mut value = String::new();
                let mut closed = false;
                while i < bytes.len() {
                    let ch = bytes[i];
                    if ch == '\\' {
                        // Escapes are decoded so `https:\/\/x` is usable as a URL
                        // and `\u002f` does not stay opaque.
                        i += 1;
                        if i < bytes.len() {
                            let (decoded, consumed) = decode_escape(&bytes[i..]);
                            value.push_str(&decoded);
                            i += consumed;
                        }
                        continue;
                    }
                    if ch == quote {
                        i += 1;
                        closed = true;
                        break;
                    }
                    // An unescaped newline ends a single-quoted string in real JS
                    // (it is a syntax error); stopping there keeps one bad quote
                    // from consuming the file.
                    if ch == '\n' {
                        break;
                    }
                    value.push(ch);
                    i += 1;
                }
                if !closed {
                    out.unterminated += 1;
                }
                prev_significant = Some('"');
                out.tokens.push(Token::Str {
                    value,
                    template: false,
                    placeholders: Vec::new(),
                });
            }
            '`' => {
                i += 1;
                let mut value = String::new();
                let mut placeholders: Vec<String> = Vec::new();
                let mut closed = false;
                while i < bytes.len() {
                    let ch = bytes[i];
                    if ch == '\\' {
                        i += 1;
                        if i < bytes.len() {
                            let (decoded, consumed) = decode_escape(&bytes[i..]);
                            value.push_str(&decoded);
                            i += consumed;
                        }
                        continue;
                    }
                    if ch == '`' {
                        i += 1;
                        closed = true;
                        break;
                    }
                    // `${ ... }` is code. Capture its source text so it is
                    // reported as a placeholder rather than as literal text, and
                    // skip it with brace-depth tracking so nested object literals
                    // or template strings inside it do not end it early.
                    if ch == '$' && bytes.get(i + 1) == Some(&'{') {
                        i += 2;
                        let start = i;
                        let mut depth = 1usize;
                        while i < bytes.len() && depth > 0 {
                            match bytes[i] {
                                '{' => depth += 1,
                                '}' => {
                                    depth -= 1;
                                    if depth == 0 {
                                        break;
                                    }
                                }
                                '\'' | '"' => {
                                    let quote = bytes[i];
                                    i += 1;
                                    while i < bytes.len() && bytes[i] != quote {
                                        if bytes[i] == '\\' {
                                            i += 1;
                                        }
                                        i += 1;
                                    }
                                }
                                '`' => {
                                    // A nested template literal: skip it whole.
                                    i += 1;
                                    let mut nested_depth = 0usize;
                                    while i < bytes.len() {
                                        match bytes[i] {
                                            '\\' => i += 1,
                                            '`' if nested_depth == 0 => break,
                                            '$' if bytes.get(i + 1) == Some(&'{') => {
                                                i += 1;
                                                nested_depth += 1;
                                            }
                                            '}' if nested_depth > 0 => nested_depth -= 1,
                                            _ => {}
                                        }
                                        i += 1;
                                    }
                                }
                                _ => {}
                            }
                            i += 1;
                        }
                        let expression: String = bytes[start..i.min(bytes.len())].iter().collect();
                        let trimmed = expression.trim();
                        if !trimmed.is_empty() {
                            placeholders.push(trimmed.to_string());
                        }
                        i += 1; // consume '}'
                        continue;
                    }
                    value.push(ch);
                    i += 1;
                }
                if !closed {
                    out.unterminated += 1;
                }
                prev_significant = Some('"');
                out.tokens.push(Token::Str {
                    value,
                    template: true,
                    placeholders,
                });
            }
            _ if c.is_ascii_digit() => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == '.') {
                    i += 1;
                }
                out.tokens.push(Token::Number {
                    value: bytes[start..i].iter().collect(),
                });
                prev_significant = Some('0');
            }
            _ if is_ident_start(c) => {
                let start = i;
                while i < bytes.len() && is_ident_continue(bytes[i]) {
                    i += 1;
                }
                let value: String = bytes[start..i].iter().collect();
                prev_significant = Some('a');
                out.tokens.push(Token::Ident { value });
            }
            _ => {
                // Punctuation, one run at a time.
                let start = i;
                while i < bytes.len() && is_punct(bytes[i]) {
                    i += 1;
                }
                if start == i {
                    i += 1;
                } else {
                    let value: String = bytes[start..i].iter().collect();
                    prev_significant = value.chars().last();
                    out.tokens.push(Token::Punct { value });
                }
            }
        }
    }
    out
}

/// Whether a `/` in this position starts a regex literal rather than dividing.
///
/// Only a value-ending token can precede a division, so the default is "regex
/// allowed". Getting this wrong in the permissive direction costs one skipped
/// token; in the restrictive direction it would poison every string that follows.
fn regex_allowed_after(prev: Option<char>) -> bool {
    match prev {
        None => true,
        // A closing bracket or a value (identifier, number, string) ends an
        // expression, so `/` divides.
        Some(')') | Some(']') | Some('}') => false,
        Some('a') | Some('0') | Some('"') | Some('\'') => false,
        _ => true,
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

fn is_ident_continue(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn is_punct(c: char) -> bool {
    matches!(
        c,
        '{' | '}'
            | '('
            | ')'
            | '['
            | ']'
            | ';'
            | ','
            | '.'
            | ':'
            | '?'
            | '='
            | '+'
            | '-'
            | '*'
            | '%'
            | '&'
            | '|'
            | '^'
            | '~'
            | '!'
            | '<'
            | '>'
            | '@'
            | '#'
    )
}

/// Decode one escape sequence starting just past the backslash.
///
/// Returns the decoded text and how many chars were consumed. Unknown escapes
/// yield the escaped character itself, which is what JavaScript does for
/// identity escapes inside strings.
fn decode_escape(rest: &[char]) -> (String, usize) {
    let Some(&c) = rest.first() else {
        return (String::new(), 0);
    };
    match c {
        'n' => ("\n".into(), 1),
        'r' => ("\r".into(), 1),
        't' => ("\t".into(), 1),
        'b' => ("\u{8}".into(), 1),
        'f' => ("\u{c}".into(), 1),
        'v' => ("\u{b}".into(), 1),
        '0' => ("\0".into(), 1),
        '\n' => (String::new(), 1),
        'x' => {
            let hex: String = rest.get(1..3).unwrap_or_default().iter().collect();
            match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                Some(ch) => (ch.to_string(), 3),
                None => ("x".into(), 1),
            }
        }
        'u' => {
            // `\u{...}` and `\uXXXX` are both legal.
            if rest.get(1) == Some(&'{') {
                let mut hex = String::new();
                let mut idx = 2;
                while let Some(&ch) = rest.get(idx) {
                    if ch == '}' {
                        break;
                    }
                    hex.push(ch);
                    idx += 1;
                }
                let consumed = idx + 1;
                match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    Some(ch) => (ch.to_string(), consumed),
                    None => ("u".into(), 1),
                }
            } else {
                let hex: String = rest.get(1..5).unwrap_or_default().iter().collect();
                match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    Some(ch) => (ch.to_string(), 5),
                    None => ("u".into(), 1),
                }
            }
        }
        other => (other.to_string(), 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(source: &str) -> Vec<String> {
        lex(source).strings(true).map(str::to_string).collect()
    }

    #[test]
    fn a_quote_inside_a_line_comment_does_not_swallow_the_bundle() {
        // The exact failure the regex approach had: prose in a comment opening a
        // phantom string, hiding every endpoint after it.
        let source =
            "// don't do this\nfetch('/api/real');\n/* it's fine */\nfetch(\"/api/also\");";
        let found = strings(source);
        assert!(found.contains(&"/api/real".to_string()), "{found:?}");
        assert!(found.contains(&"/api/also".to_string()), "{found:?}");
        assert_eq!(lex(source).unterminated, 0);
    }

    #[test]
    fn a_block_comment_containing_a_fake_endpoint_is_not_mined() {
        let source = "/* fetch('/api/dead') */ fetch('/api/live');";
        let found = strings(source);
        assert_eq!(found, vec!["/api/live".to_string()]);
    }

    #[test]
    fn regex_literals_are_not_read_as_division_or_as_strings() {
        let source = r#"var re = /["']\/api\/hidden/g; fetch('/api/visible');"#;
        let found = strings(source);
        assert_eq!(found, vec!["/api/visible".to_string()], "{found:?}");
    }

    #[test]
    fn division_after_a_value_is_not_treated_as_a_regex() {
        let source = "const half = total / 2; fetch('/api/after-division');";
        let found = strings(source);
        assert_eq!(found, vec!["/api/after-division".to_string()], "{found:?}");
        assert_eq!(lex(source).unterminated, 0);
    }

    #[test]
    fn template_placeholders_are_code_not_text() {
        let source = "const u = `${API_BASE}/v1/items/${id}/detail`;";
        let lexed = lex(source);
        let token = lexed
            .tokens
            .iter()
            .find(|token| token.is_template())
            .expect("template token");
        match token {
            Token::Str {
                value,
                placeholders,
                ..
            } => {
                assert_eq!(value, "/v1/items//detail");
                assert_eq!(
                    placeholders,
                    &vec!["API_BASE".to_string(), "id".to_string()]
                );
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_template_with_only_an_interpolation_carries_no_path() {
        let source = "const u = `${base}`;";
        let found = strings(source);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn nested_braces_and_strings_inside_a_placeholder_do_not_end_it_early() {
        let source = r#"const u = `${fn({a: 1, b: "}"})}/tail`; fetch('/api/after');"#;
        let found = strings(source);
        assert!(found.iter().any(|s| s.ends_with("/tail")), "{found:?}");
        assert!(found.contains(&"/api/after".to_string()), "{found:?}");
    }

    #[test]
    fn escaped_quotes_and_url_slashes_are_decoded() {
        let found = strings(r#"a("x\"y"); b('https:\/\/api.test\/v1');"#);
        assert!(found.contains(&"x\"y".to_string()), "{found:?}");
        assert!(
            found.contains(&"https://api.test/v1".to_string()),
            "{found:?}"
        );
    }

    #[test]
    fn unicode_escapes_decode_and_unknown_escapes_pass_through() {
        let found = strings(r#"a("\u002fapi\u{2f}v2"); b("\q");"#);
        assert!(found.contains(&"/api/v2".to_string()), "{found:?}");
        assert!(found.contains(&"q".to_string()), "{found:?}");
    }

    #[test]
    fn a_truncated_bundle_is_reported_not_silently_short() {
        let lexed = lex("fetch('/api/one'); /* unterminated comment");
        assert_eq!(lexed.unterminated, 1);
        // Everything before the truncation is still available.
        assert!(lexed.strings(true).any(|s| s == "/api/one"));
    }

    #[test]
    fn an_unterminated_string_does_not_consume_the_rest_of_the_line() {
        let lexed = lex("a('broken\nfetch('/api/next');");
        assert!(lexed.unterminated >= 1);
        assert!(
            lexed.strings(true).any(|s| s == "/api/next"),
            "recovery must resume after the bad quote: {:?}",
            lexed.strings(true).collect::<Vec<_>>()
        );
    }

    #[test]
    fn minified_one_line_bundles_lex_completely() {
        let source = "var a=1;function b(){return fetch('/api/x',{headers:{'x':'y'}})}";
        let lexed = lex(source);
        assert_eq!(lexed.unterminated, 0);
        let found: Vec<&str> = lexed.strings(false).collect();
        assert_eq!(found, vec!["/api/x", "x", "y"]);
        assert!(lexed.identifiers().any(|id| id == "fetch"));
    }

    #[test]
    fn identifiers_and_numbers_are_tokenized() {
        let lexed = lex("const api2 = 0x1f + 10;");
        let idents: Vec<&str> = lexed.identifiers().collect();
        assert_eq!(idents, vec!["const", "api2"]);
        assert!(matches!(lexed.tokens[3], Token::Number { .. }));
    }

    #[test]
    fn regex_character_class_with_slash_terminates_correctly() {
        let source = r#"x.replace(/[/]/, ''); fetch('/api/ok');"#;
        let found = strings(source);
        assert!(found.contains(&"/api/ok".to_string()), "{found:?}");
    }
}
