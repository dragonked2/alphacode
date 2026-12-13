//! Keep URL query parameters intact when invoking a shell.
//!
//! Plain curl commands with ampersand-separated parameters can be quoted
//! automatically. Other commands with URL query operators require explicit
//! quoting before the shell runs.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellUrlSafety {
    Clean,
    Warning(String),
}

impl ShellUrlSafety {
    pub fn runs_immediately(&self) -> bool {
        matches!(self, ShellUrlSafety::Clean)
    }
}

/// Quote a plain curl URL whose ampersands separate query parameters.
/// Keep ambiguous shell commands on the normal validation path.
pub fn quote_curl_query_url(command: &str) -> Option<String> {
    if command
        .bytes()
        .any(|byte| byte.is_ascii_control() && byte != b'\t')
    {
        return None;
    }
    let mut words = command.split([' ', '\t']).filter(|word| !word.is_empty());
    if !matches!(words.next()?, "curl" | "curl.exe") {
        return None;
    }

    let url = words.by_ref().find(|word| {
        !matches!(
            *word,
            "-s" | "-S"
                | "-sS"
                | "-f"
                | "-fsS"
                | "-L"
                | "-I"
                | "-v"
                | "--silent"
                | "--show-error"
                | "--fail"
                | "--location"
                | "--head"
                | "--verbose"
        )
    })?;
    if words.next().is_some()
        || !(url.starts_with("https://") || url.starts_with("http://"))
        || !url
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b":/?&=._~-+@,".contains(&byte))
    {
        return None;
    }

    let (_, query) = url.split_once('?')?;
    let (_, extra_parameters) = query.split_once('&')?;
    if !extra_parameters.split('&').all(|parameter| {
        parameter.split_once('=').is_some_and(|(key, _)| {
            !key.is_empty()
                && key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._~-".contains(&byte))
        })
    }) {
        return None;
    }

    let trimmed = command.trim_end_matches([' ', '\t']);
    let start = trimmed.len() - url.len();
    Some(format!(
        "{}\"{url}\"{}",
        &command[..start],
        &command[trimmed.len()..]
    ))
}

/// Detect Windows-URL-safety issues in a command string. Cheap,
/// deterministic, no network.
pub fn scan_for_shell_url_issues(command: &str) -> ShellUrlSafety {
    let mut details = Vec::new();
    if let Some(warning) = detect_url_with_shell_chars(command) {
        details.push(warning);
    }
    if let Some(detail) = detect_unquoted_query_path(command) {
        details.push(detail);
    }
    if let Some(detail) = detect_findstr_with_url(command) {
        details.push(detail);
    }
    if let Some(detail) = detect_powershell_pipe_with_url(command) {
        details.push(detail);
    }
    if details.is_empty() {
        return ShellUrlSafety::Clean;
    }
    ShellUrlSafety::Warning(format!(
        "Command not run: quote the entire URL, for example `curl \"https://example.test/path?a=1&b=2\"`, or use `webfetch`. {}.",
        details.join(". ")
    ))
}

/// A bare path carrying a multi-parameter query, e.g. `/api/usage?start=2&end=3`.
///
/// The absolute-URL scan above only matches `http://` / `https://`, so a loop
/// over API paths — the ordinary shape of a recon sweep, `for p in /api/a
/// /api/usage?start=2&end=3` — slipped past it and reached the shell, which
/// reported:
///
/// ```text
/// /usr/bin/bash: -c: line 1: syntax error near unexpected token `&'
/// ```
///
/// The whole command is lost, the run looks like the model wrote broken shell,
/// and a retry costs a turn. An unquoted `&` or `|` inside a query string is
/// the actual defect, and it is visible before the shell ever runs.
///
/// Only the *unquoted* case is flagged: quoting is the fix, and a quoted path
/// with the same characters is exactly what the operator should have written.
fn detect_unquoted_query_path(command: &str) -> Option<String> {
    // Both shapes must be detected, and they need different readers:
    //
    // * A query character that survives tokenization (`|`, `<`, `>`, `^`) is
    //   visible in the token's text, so the token scan below finds it.
    // * `&` does not survive. It is a control operator, so the tokenizer ends
    //   the token before it — `/api/usage?start=2` and `end=3` become separate
    //   tokens and neither one contains the defect. The command that actually
    //   reaches the shell is still broken, which is why the raw-text scan is
    //   needed; checking tokens alone declared this case safe.
    if let Some(detail) = detect_query_split_by_operator(command) {
        return Some(detail);
    }
    for token in super::tokenize::tokenize(command) {
        if token.is_operator || token.was_quoted {
            continue;
        }
        let text = token.text.as_str();
        // A path with a query, not an absolute URL (that case is handled above
        // with a more specific message) and not a flag.
        if !text.contains('?') || text.starts_with('-') || contains_url(text) {
            continue;
        }
        let Some((_, query)) = text.split_once('?') else {
            continue;
        };
        let bad: Vec<char> = ['|', '<', '>', '^']
            .into_iter()
            .filter(|character: &char| query.contains(*character))
            .collect();
        if bad.is_empty() {
            continue;
        }
        return Some(format!(
            "`{text}` is an unquoted path whose query contains {:?}; the shell \
             reads them as operators and splits the command",
            bad
        ));
    }
    None
}

/// Detect a query string the shell will split at `&`, from the raw command text.
///
/// The shape is an unquoted path-with-query immediately followed by `&` and a
/// parameter assignment: `for p in /api/usage?start=2&end=3`. That is the
/// ordinary way a recon sweep is written, and it dies with
/// `syntax error near unexpected token '&'`.
///
/// Quoting is tracked so a correctly quoted URL is not flagged, `&&` is not
/// mistaken for a parameter separator, and a leading `/` is required so shell
/// arithmetic and ordinary `a&b` prose are left alone.
fn detect_query_split_by_operator(command: &str) -> Option<String> {
    let bytes = command.as_bytes();
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    // Start of the current unquoted word, if we are inside one.
    let mut word_start: Option<usize> = None;

    while i < bytes.len() {
        let byte = bytes[i];
        match byte {
            b'\\' if !in_single => {
                i += 2;
                continue;
            }
            b'\'' if !in_double => {
                in_single = !in_single;
                word_start.get_or_insert(i);
                i += 1;
                continue;
            }
            b'"' if !in_single => {
                in_double = !in_double;
                word_start.get_or_insert(i);
                i += 1;
                continue;
            }
            _ => {}
        }
        if in_single || in_double {
            i += 1;
            continue;
        }
        if byte.is_ascii_whitespace() {
            word_start = None;
            i += 1;
            continue;
        }
        if byte == b'&' && word_start.is_some() {
            let start = word_start.unwrap_or(0);
            let word = &command[start..i];
            // A double `&&` is the shell's and-operator, not a parameter.
            let is_and_operator = bytes.get(i + 1) == Some(&b'&');
            if !is_and_operator && looks_like_path_parameter_boundary(word, &command[i + 1..]) {
                return Some(format!(
                    "`{word}&...` is an unquoted path whose query continues past `&`; the                      shell reads `&` as an operator and splits the command"
                ));
            }
            word_start = None;
            i += 1;
            continue;
        }
        // A bare control operator ends the word without being a parameter split.
        if matches!(byte, b';' | b'|' | b'<' | b'>') {
            word_start = None;
            i += 1;
            continue;
        }
        word_start.get_or_insert(i);
        i += 1;
    }
    None
}

/// Whether `word` is a path-with-query and `rest` starts a parameter assignment.
fn looks_like_path_parameter_boundary(word: &str, rest: &str) -> bool {
    // A URL is reported by the absolute-URL scan with a more specific message.
    if word.starts_with("http://") || word.starts_with("https://") {
        return false;
    }
    // Require a path-like word: a leading `/` and a query.
    if !word.starts_with('/') || !word.contains('?') {
        return false;
    }
    // The token after `&` must look like `key=value`, which is what makes this a
    // query continuation rather than a background job.
    let name_len = rest
        .bytes()
        .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        .count();
    name_len > 0 && rest.as_bytes().get(name_len) == Some(&b'=')
}

fn detect_url_with_shell_chars(command: &str) -> Option<String> {
    // Find any URL that contains &, |, <, >, ^, or ! in the query string
    // (i.e. after the `?`).
    let bytes = command.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Look for `http://` or `https://`
        if bytes[i..].starts_with(b"http://") || bytes[i..].starts_with(b"https://") {
            let url_start = i;
            // Find end of URL: whitespace, a quote, a closing parenthesis,
            // or end-of-string. Matching surrounding quotes make operators
            // literal data, so do not block those commands.
            let quote = i
                .checked_sub(1)
                .and_then(|previous| bytes.get(previous).copied())
                .filter(|byte| matches!(byte, b'"' | b'\''));
            let mut j = i;
            while j < bytes.len()
                && !bytes[j].is_ascii_whitespace()
                && bytes[j] != b'"'
                && bytes[j] != b'\''
                && (quote.is_some() || bytes[j] != b')')
            {
                j += 1;
            }
            let quoted = quote.is_some_and(|quote| bytes.get(j) == Some(&quote));
            let url = std::str::from_utf8(&bytes[url_start..j]).ok()?;
            // Check if there's a query string
            if !quoted && let Some(q) = url.find('?') {
                let query = &url[q..];
                let bad_chars: &[char] = &['&', '|', '<', '>', '^', '!'];
                let mut found = Vec::new();
                for c in bad_chars {
                    if query.contains(*c) {
                        found.push(*c);
                    }
                }
                if !found.is_empty() {
                    return Some(format!(
                        "URL contains shell metacharacter(s) {:?} in an unquoted query string; the shell will split or redirect the command instead of passing the full URL",
                        found
                    ));
                }
            }
            i = j;
        } else {
            i += 1;
        }
    }
    None
}

fn detect_findstr_with_url(command: &str) -> Option<String> {
    let lower = command.to_ascii_lowercase();
    if !lower.contains("findstr") {
        return None;
    }
    if !contains_url(command) {
        return None;
    }
    Some(
        "`findstr` is being applied to a URL. The common Windows trap is \
         that the URL's `&` is interpreted by cmd.exe, and findstr runs on \
         an empty pipe. Use `findstr /R` with explicit patterns, or move to \
         a Python script that does the URL fetch + pattern match in one step."
            .to_string(),
    )
}

fn detect_powershell_pipe_with_url(command: &str) -> Option<String> {
    let lower = command.to_ascii_lowercase();
    let has_ps = lower.contains("powershell")
        || lower.contains("invoke-webrequest")
        || lower.contains("iwr ");
    if !has_ps {
        return None;
    }
    // PowerShell chained with `| findstr` or `| Select-String` on a URL
    // tends to fail on Windows when the URL has `&` in it.
    if (lower.contains("findstr") || lower.contains("select-string")) && contains_url(command) {
        return Some(
            "PowerShell is receiving piped output from a URL. The Windows \
             trap: `&` in the URL terminates the command at the shell \
             level. Use `Invoke-WebRequest -Uri $url -OutFile out.html` \
             then `Get-Content out.html | Select-String pattern`."
                .to_string(),
        );
    }
    None
}

fn contains_url(s: &str) -> bool {
    s.contains("http://") || s.contains("https://")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_curl_query_is_quoted_without_changing_the_url() {
        let command = "curl -fsS https://example.test/?a=1&b=two&empty= ";
        let quoted = quote_curl_query_url(command).unwrap();
        assert_eq!(
            quoted,
            "curl -fsS \"https://example.test/?a=1&b=two&empty=\" "
        );
        assert!(scan_for_shell_url_issues(&quoted).runs_immediately());
    }

    #[test]
    fn ambiguous_curl_commands_are_not_rewritten() {
        for command in [
            "curl https://example.test/?a=1&whoami",
            "curl https://example.test/?a=1&&b=2",
            "curl https://example.test/?a=1&b=2 | jq .",
            "curl https://example.test/?a=1&b=2\nwhoami",
            "curl https://example.test/?a=1&b=$(whoami)",
            "curl https://example.test/?a=1&b=%PATH%",
            "echo https://example.test/?a=1&b=2",
        ] {
            assert!(quote_curl_query_url(command).is_none(), "{command}");
            assert!(
                !scan_for_shell_url_issues(command).runs_immediately(),
                "{command}"
            );
        }
    }

    #[test]
    fn quoted_url_with_parentheses_and_query_passes() {
        let command = "curl \"https://example.test/?a=one&b=(two)\"";
        assert!(scan_for_shell_url_issues(command).runs_immediately());
    }

    #[test]
    fn clean_linux_command_passes() {
        let v =
            scan_for_shell_url_issues("curl -s \"https://api.example.com/users?a=1&b=2\" | jq .");
        assert!(v.runs_immediately());
    }

    #[test]
    fn url_with_ampersand_in_query_triggers_warning() {
        let v = scan_for_shell_url_issues("curl https://api.example.com/?a=1&b=2");
        match v {
            ShellUrlSafety::Warning(s) => {
                assert!(s.contains("metacharacter"));
                assert!(s.contains("Command not run"));
            }
            _ => panic!("expected Warning"),
        }
    }

    #[test]
    fn url_with_pipe_in_query_triggers_warning() {
        let v = scan_for_shell_url_issues("curl https://api.example.com/?q=a|b");
        assert!(!v.runs_immediately());
    }

    #[test]
    fn findstr_with_url_triggers_warning() {
        let v =
            scan_for_shell_url_issues("curl https://api.example.com/?a=1&b=2 | findstr \"200\"");
        match v {
            ShellUrlSafety::Warning(s) => {
                assert!(s.contains("findstr"));
            }
            _ => panic!("expected Warning"),
        }
    }

    #[test]
    fn powershell_pipe_with_url_triggers_warning() {
        let v = scan_for_shell_url_issues(
            "curl https://api.example.com/?a=1&b=2 | powershell Select-String pattern",
        );
        match v {
            ShellUrlSafety::Warning(s) => {
                assert!(s.contains("PowerShell"));
            }
            _ => panic!("expected Warning"),
        }
    }

    #[test]
    fn clean_powershell_no_url_passes() {
        let v = scan_for_shell_url_issues("powershell Get-Process | Select-String chrome");
        assert!(v.runs_immediately());
    }

    #[test]
    fn unquoted_relative_path_with_query_is_refused_not_sent_to_the_shell() {
        // The shape a recon sweep actually writes: a loop over API paths. The
        // absolute-URL scan never matched these, so bash received the `&` and
        // reported "syntax error near unexpected token `&'".
        for command in [
            "for p in /login /api/usage?start=2&end=3; do echo $p; done",
            "curl -s http://host/api/usage?start=2&end=3 | head",
            "wget http://host/api/items?page=1&limit=50",
        ] {
            match scan_for_shell_url_issues(command) {
                ShellUrlSafety::Warning(message) => {
                    assert!(message.contains("unquoted"), "{command}: {message}");
                }
                ShellUrlSafety::Clean => panic!("expected a refusal for {command}"),
            }
        }
    }

    #[test]
    fn quoting_the_same_path_is_the_fix_and_passes() {
        // Quoting is what the operator should have written, so it must not be
        // refused -- a gate that blocks its own remedy is worse than none.
        for command in [
            "for p in /login '/api/usage?start=2&end=3'; do echo $p; done",
            "curl -s 'http://host/api/usage?start=2&end=3' | head",
            "wget 'http://host/api/items?page=1&limit=50'",
        ] {
            assert!(
                scan_for_shell_url_issues(command).runs_immediately(),
                "a quoted query must pass: {command}"
            )
        }
    }

    #[test]
    fn ordinary_queries_and_globs_are_not_mistaken_for_shell_operators() {
        // A `|` inside a grep pattern is a quoted argument, and a single `?`
        // used as a filename glob with no operator after it is ordinary shell.
        for command in [
            "grep -rn 'a|b' src/",
            "ls src/file?.rs",
            "curl -s 'http://host/items?page=2'",
        ] {
            assert!(
                scan_for_shell_url_issues(command).runs_immediately(),
                "false positive: {command}"
            )
        }
    }
}
