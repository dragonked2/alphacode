//! Keep URL query parameters intact when invoking a shell.
//!
//! Unambiguous curl commands with ampersand-separated parameters can be quoted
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

struct ShellWord {
    text: String,
    start: usize,
    quoted: bool,
}

/// Split only on unquoted whitespace. Query operators stay attached to a URL,
/// while quoted curl options such as headers remain one argument.
fn shell_words(command: &str) -> Option<Vec<ShellWord>> {
    let mut words = Vec::new();
    let mut text = String::new();
    let mut start = None;
    let mut quote = None;
    let mut quoted = false;
    let mut escaped = false;
    let mut chars = command.char_indices().peekable();
    while let Some((offset, character)) = chars.next() {
        if escaped {
            text.push(character);
            escaped = false;
            continue;
        }
        if let Some(active_quote) = quote {
            if character == active_quote {
                quote = None;
            } else if character == '\\'
                && active_quote == '"'
                && chars
                    .peek()
                    .is_some_and(|(_, next)| matches!(*next, '"' | '\\'))
            {
                escaped = true;
            } else {
                text.push(character);
            }
            continue;
        }
        if character == '\\'
            && chars
                .peek()
                .is_some_and(|(_, next)| next.is_whitespace() || matches!(*next, '\'' | '"' | '\\'))
        {
            start.get_or_insert(offset);
            escaped = true;
            continue;
        }
        if matches!(character, '\'' | '"') {
            start.get_or_insert(offset);
            quoted = true;
            quote = Some(character);
            continue;
        }
        if character.is_whitespace() {
            if let Some(start) = start.take() {
                words.push(ShellWord {
                    text: std::mem::take(&mut text),
                    start,
                    quoted,
                });
                quoted = false;
            }
            continue;
        }
        start.get_or_insert(offset);
        text.push(character);
    }
    if quote.is_some() || escaped {
        return None;
    }
    if let Some(start) = start {
        words.push(ShellWord {
            text,
            start,
            quoted,
        });
    }
    Some(words)
}

/// Quote a curl URL whose ampersands separate query parameters when the
/// command shape is unambiguous. A plain output pipeline is preserved.
pub fn quote_curl_query_url(command: &str) -> Option<String> {
    if command
        .bytes()
        .any(|byte| byte.is_ascii_control() && byte != b'\t')
    {
        return None;
    }
    let words = shell_words(command)?;
    let program = words.first()?.text.rsplit(['/', '\\']).next()?;
    if !program.eq_ignore_ascii_case("curl") && !program.eq_ignore_ascii_case("curl.exe") {
        return None;
    }
    let mut index = 1;
    let mut url: Option<(&str, usize)> = None;
    while index < words.len() {
        let word = words.get(index)?.text.as_str();
        if matches!(
            word,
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
                | "--compressed"
                | "--globoff"
                | "--get"
                | "-G"
                | "-k"
                | "--insecure"
        ) {
            index += 1;
            continue;
        }
        if word.starts_with('-')
            && !word.starts_with("--")
            && word[1..]
                .bytes()
                .all(|byte| b"sSfLIOvkgifG".contains(&byte))
        {
            index += 1;
            continue;
        }
        if matches!(word, "-m" | "--max-time" | "--connect-timeout" | "--retry") {
            index += 2;
            if index > words.len() {
                return None;
            }
            continue;
        }
        if [
            "--max-time=",
            "--connect-timeout=",
            "--retry=",
            "--output=",
            "--header=",
            "--request=",
            "--user-agent=",
            "--data=",
            "--data-raw=",
            "--data-binary=",
            "--data-urlencode=",
            "--user=",
        ]
        .iter()
        .any(|prefix| word.starts_with(prefix))
        {
            index += 1;
            continue;
        }
        if matches!(
            word,
            "-o" | "--output"
                | "-H"
                | "--header"
                | "-X"
                | "--request"
                | "-A"
                | "--user-agent"
                | "-d"
                | "--data"
                | "--data-raw"
                | "--data-binary"
                | "--data-urlencode"
                | "-u"
                | "--user"
                | "--url"
        ) {
            let value = words.get(index + 1)?;
            if matches!(word, "--url") {
                if value.quoted {
                    return None;
                }
                url = Some((&value.text, value.start));
                break;
            }
            index += 2;
            continue;
        }
        if let Some(value) = word.strip_prefix("--url=") {
            let token = words.get(index)?;
            if token.quoted {
                return None;
            }
            url = Some((value, token.start + "--url=".len()));
            break;
        }
        if word.starts_with("http://") || word.starts_with("https://") {
            let token = words.get(index)?;
            if token.quoted {
                return None;
            }
            url = Some((word, token.start));
            break;
        }
        return None;
    }
    let (url, start) = url?;
    // cmd.exe expands %NAME% even inside double quotes. Quoting an otherwise
    // safe URL must not turn an environment reference into a runnable URL.
    if url.split('%').skip(1).step_by(2).any(|name| {
        !name.is_empty()
            && name
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    }) {
        return None;
    }
    if !(url.starts_with("https://") || url.starts_with("http://"))
        || !url
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b":/?&=._~-+@,%".contains(&byte))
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

    let end = start + url.len();
    let suffix = &command[end..];
    // A clearly separated output pipeline is unambiguous: quote only the URL
    // argument and preserve the caller's filter. Other compound commands may
    // use `&` or control operators intentionally, so leave them on the refusal
    // path rather than guessing where the command ends.
    let suffix_trimmed = suffix.trim_start_matches([' ', '\t']);
    let is_output_pipeline = suffix_trimmed.starts_with('|')
        && !suffix_trimmed.starts_with("||")
        && suffix.len() != suffix_trimmed.len();
    if !suffix_trimmed.is_empty() && !is_output_pipeline {
        return None;
    }
    Some(format!("{}\"{url}\"{}", &command[..start], suffix))
}

/// Detect Windows-URL-safety issues in a command string. Cheap,
/// deterministic, no network.
pub fn scan_for_shell_url_issues(command: &str) -> ShellUrlSafety {
    scan_for_shell_url_issues_inner(command, false)
}

/// Windows `cmd.exe` expands `%NAME%` even inside double-quoted arguments.
/// Use this variant when Git Bash is unavailable so quoted URLs cannot pass
/// through with their query silently rewritten by environment expansion.
pub fn scan_for_shell_url_issues_with_cmd_fallback(command: &str) -> ShellUrlSafety {
    scan_for_shell_url_issues_inner(command, true)
}

fn scan_for_shell_url_issues_inner(command: &str, cmd_fallback: bool) -> ShellUrlSafety {
    let mut details = Vec::new();
    if let Some(warning) = detect_url_with_shell_chars(command, cmd_fallback) {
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
/// Only the *unquoted* case is flagged. Backslash escaping is shell-specific
/// (it does not protect `&` in cmd.exe), so quoting is the portable fix.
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
/// arithmetic and ordinary `a&b` prose are left alone. Backslash escapes are
/// intentionally not accepted because the command may run under cmd.exe.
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
                    "`{word}&...` is an unquoted path whose query continues past `&`; the shell reads `&` as an operator and splits the command"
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

fn detect_url_with_shell_chars(command: &str, cmd_fallback: bool) -> Option<String> {
    // Find URLs containing characters that shells can treat as operators,
    // expansions, or globs. The URL's query is especially important because
    // otherwise ordinary-looking parameters can become a second command.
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
            if cmd_fallback && contains_cmd_percent_expansion(url) {
                return Some(
                    "URL contains a `%NAME%` sequence that cmd.exe expands even inside quotes; use Git Bash or pass the URL through a PowerShell variable"
                        .to_string(),
                );
            }
            // Globs can rewrite the URL even before the query; expansions and
            // command separators are most often smuggled in query values.
            if !quoted
                && url
                    .chars()
                    .any(|character| matches!(character, '*' | '[' | ']'))
            {
                return Some(
                    "URL contains an unquoted shell glob character; quote the complete URL so the shell passes it to curl unchanged"
                        .to_string(),
                );
            }
            if !quoted && let Some(q) = url.find('?') {
                let query = &url[q + 1..];
                let bad_chars: &[char] = &[
                    '&', '|', '<', '>', '^', '!', ';', '$', '`', '(', ')', '*', '[', ']', '?',
                ];
                let mut found = Vec::new();
                for character in query.chars() {
                    if bad_chars.contains(&character) && !found.contains(&character) {
                        found.push(character);
                    }
                }
                // A closing parenthesis also terminates this lightweight URL
                // scan, but in an unquoted query it is still shell syntax.
                if bytes.get(j) == Some(&b')') && !found.contains(&')') {
                    found.push(')');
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

fn contains_cmd_percent_expansion(value: &str) -> bool {
    let percent_positions: Vec<usize> =
        value.match_indices('%').map(|(offset, _)| offset).collect();
    percent_positions
        .windows(2)
        .any(|pair| pair[1] > pair[0] + 1)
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

        let piped = "curl -fsS https://example.test/?a=1&b=2 | jq .";
        let piped_quoted = quote_curl_query_url(piped).unwrap();
        assert_eq!(
            piped_quoted,
            "curl -fsS \"https://example.test/?a=1&b=2\" | jq ."
        );
        assert!(scan_for_shell_url_issues(&piped_quoted).runs_immediately());
    }

    #[test]
    fn ambiguous_curl_commands_are_not_rewritten() {
        for command in [
            "curl https://example.test/?a=1&whoami",
            "curl https://example.test/?a=1&&b=2",
            "curl https://example.test/?a=1&b=2\nwhoami",
            "curl https://example.test/?a=1&b=$(whoami)",
            "curl https://example.test/?a=1&b=%PATH%",
            "echo https://example.test/?a=1&b=2",
            // A backslash escapes `&` in Bash but not in cmd.exe, and the
            // shared guard must be safe for either Windows shell backend.
            r"curl https://example.test/?a=1\&b=2",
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
    fn cmd_fallback_rejects_percent_variable_expansion_even_when_quoted() {
        let command = "curl \"https://example.test/?q=%PATH%\"";
        assert!(scan_for_shell_url_issues(command).runs_immediately());
        assert!(matches!(
            scan_for_shell_url_issues_with_cmd_fallback(command),
            ShellUrlSafety::Warning(message) if message.contains("cmd.exe")
        ));
        assert!(
            scan_for_shell_url_issues_with_cmd_fallback("curl \"https://example.test/?q=%20\"")
                .runs_immediately()
        );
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
    fn url_with_shell_expansion_separator_or_glob_is_rejected_when_unquoted() {
        for command in [
            "curl https://example.test/?q=a;whoami",
            "curl https://example.test/?q=$(whoami)",
            "curl https://example.test/?q=`whoami`",
            "curl https://example.test/?q=a)b",
            "curl https://example.test/?q=*",
            "curl https://example.test/?q=[ab]",
        ] {
            assert!(
                matches!(
                    scan_for_shell_url_issues(command),
                    ShellUrlSafety::Warning(_)
                ),
                "{command}"
            );
        }

        for command in [
            "curl \"https://example.test/?q=a;whoami\"",
            "curl \"https://example.test/?q=$(whoami)\"",
            "curl \"https://example.test/?q=`whoami`\"",
        ] {
            assert!(
                scan_for_shell_url_issues(command).runs_immediately(),
                "{command}"
            );
        }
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
