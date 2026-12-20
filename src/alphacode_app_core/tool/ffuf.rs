use super::{Tool, ToolContext, ToolOutput};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

const DEFAULT_TIMEOUT: u64 = 40;
const DEFAULT_THREADS: usize = 40;
const MAX_WORDLIST_BYTES: u64 = 32 * 1024 * 1024;

pub struct FfufTool;

#[derive(Deserialize)]
struct FfufInput {
    url: String,
    #[serde(default)]
    wordlist: Option<String>,
    #[serde(default)]
    extensions: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_usize_from_string_or_number"
    )]
    threads: Option<usize>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u64_from_string_or_number"
    )]
    timeout: Option<u64>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u64_from_string_or_number"
    )]
    rate_limit: Option<u64>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    data: Option<String>,
    #[serde(default)]
    headers: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    no_color: bool,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_usize_from_string_or_number"
    )]
    max_entries: Option<usize>,
}

#[async_trait]
impl Tool for FfufTool {
    fn name(&self) -> &str {
        "ffuf"
    }

    fn description(&self) -> &str {
        "Fast web fuzzer for directory and parameter discovery. Brute-forces paths, parameters, and virtual hosts against authorized web servers. If ffuf or Go is missing, Alphacode attempts to install them on first use; wait for the tool result before choosing another approach, and treat setup failures as a scan that did not run."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["url", "wordlist", "max_entries", "rate_limit"],
            "properties": {
                "intent": super::intent_schema_property(),
                "url": {
                    "type": "string",
                    "description": "Target URL with a FUZZ placeholder (e.g., 'https://target/FUZZ')."
                },
                "wordlist": {
                    "type": "string",
                    "description": "Required. Path to a wordlist file up to 32 MiB, one entry per line. ffuf ships no wordlist of its own, so this must point at a real file."
                },
                "max_entries": {
                    "type": "integer", "minimum": 1, "maximum": 100000,
                    "description": "Required explicit search-space bound. State this count (and wordlist source/alphabet/length where applicable) before enumeration."
                },
                "extensions": {
                    "type": "string",
                    "description": "File extensions to try (e.g., 'php,html,bak')."
                },
                "threads": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": super::recon_common::MAX_RECON_WORKERS,
                    "description": "Number of concurrent threads (1 to 500). Default: 40."
                },
                "timeout": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 120,
                    "description": "Request timeout in seconds (1 to 120). Default: 40."
                },
                "rate_limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 100,
                    "description": "Requests per second cap (1 to 100). Unlimited (0) is rejected. Required."
                },
                "method": {
                    "type": "string",
                    "description": "HTTP method (GET, POST, etc.). Default: GET."
                },
                "data": {
                    "type": "string",
                    "description": "POST body data."
                },
                "headers": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Custom headers (e.g., ['Authorization: Bearer token'])."
                },
                "no_color": {
                    "type": "boolean",
                    "description": "Accepted for compatibility; structured tool output is always uncolored."
                }
            }
        })
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        let params: FfufInput = serde_json::from_value(input)?;
        let args = build_args(&params)?;

        let output = super::recon_common::run_bounded(
            "ffuf",
            &args,
            super::recon_common::DEFAULT_TOOL_TIMEOUT,
        )
        .await
        .map_err(|e| {
            if e.starts_with("failed to run") {
                anyhow::anyhow!("{e}. {}", super::recon_common::install_hint("ffuf"))
            } else {
                anyhow::anyhow!("{e}")
            }
        })?;

        if !output.status.success() {
            return Err(anyhow::anyhow!(
                "{}",
                super::recon_common::describe_failure("ffuf", &output)
            ));
        }

        // Parse the results instead of handing raw stdout to the model. ffuf
        // prints a banner and a `\r` progress redraw alongside results, so the
        // previous behaviour fed all of that to the model verbatim and, unlike
        // every sibling tool, reported no `count` — so a caller could not tell
        // an empty scan from a truncated one.
        let (records, total, truncated) = super::recon_common::parse_lines(&output.stdout);
        let lines: Vec<String> = records
            .iter()
            .map(|line| format_ffuf_result(line))
            .collect::<Result<_>>()?;

        let mut result = format!("ffuf found {total} results for {}:\n\n", params.url);
        for line in &lines {
            result.push_str(line);
            result.push('\n');
        }
        result.push_str(&super::recon_common::truncation_notice(lines.len(), total));
        if total == 0 {
            result.push_str(
                "\n[no matches. If the wordlist is small or the filter is strict, this may be a true negative — confirm the target responds at the base URL before concluding there is nothing there.]",
            );
        }

        let mut metadata = HashMap::new();
        metadata.insert("url".to_string(), json!(params.url));
        metadata.insert("count".to_string(), json!(lines.len()));
        metadata.insert("total_found".to_string(), json!(total));
        metadata.insert("truncated".to_string(), json!(truncated));
        metadata.insert(
            "thread_count".to_string(),
            json!(params.threads.unwrap_or(DEFAULT_THREADS)),
        );
        metadata.insert("max_entries".to_string(), json!(params.max_entries));

        Ok(ToolOutput::new(result)
            .with_title(format!("ffuf: {total} results"))
            .with_metadata(json!(metadata)))
    }
}

impl FfufTool {
    pub fn new() -> Self {
        Self
    }
}

fn build_args(params: &FfufInput) -> Result<Vec<String>> {
    let max_entries = params.max_entries.ok_or_else(|| anyhow::anyhow!(
        "ffuf requires `max_entries` as an explicit search-space bound; estimate the wordlist size first (example: {{\"max_entries\":5000}})"
    ))?;
    if max_entries == 0 || max_entries > 100_000 {
        anyhow::bail!(
            "max_entries must be between 1 and 100000; split larger jobs into bounded runs"
        );
    }
    let rate_limit = params.rate_limit.ok_or_else(|| anyhow::anyhow!(
        "ffuf requires a bounded `rate_limit` in requests/second (example: {{\"rate_limit\":5}})"
    ))?;
    if rate_limit == 0 || rate_limit > 100 {
        anyhow::bail!(
            "rate_limit must be between 1 and 100 requests/second; unlimited enumeration is disabled"
        );
    }
    let url = super::recon_common::validate_target(&params.url)?;
    if !url.contains("FUZZ") {
        return Err(anyhow::anyhow!(
            "ffuf needs a `FUZZ` placeholder in the URL, e.g. \
             `https://example.com/FUZZ`. Got `{url}`."
        ));
    }

    let mut args = Vec::new();
    args.push("-u".to_string());
    args.push(url);

    // A wordlist is mandatory; the previous default of the bare relative path
    // `common.txt` does not exist in the agent's working directory, so the
    // *default* call always failed. Fail with an actionable message instead of
    // pointing at a file that was never there.
    match params.wordlist.as_deref() {
        Some(wordlist) => {
            let checked = super::recon_common::validate_file_arg(wordlist, "wordlist")?;
            let count = bounded_wordlist_line_count(&checked)?;
            if count > max_entries {
                anyhow::bail!(
                    "wordlist has {count} entries, exceeding declared max_entries={max_entries}; use a smaller bounded wordlist"
                );
            }
            args.push("-w".to_string());
            args.push(checked);
        }
        None => {
            return Err(anyhow::anyhow!(
                "ffuf requires a `wordlist` path. Pass one explicitly, e.g. \
                 {{\"url\": \"https://example.com/FUZZ\", \"wordlist\": \"common.txt\"}}. \
                 ffuf ships no wordlist of its own."
            ));
        }
    }

    if let Some(ref ext) = params.extensions {
        args.push("-e".to_string());
        args.push(ext.clone());
    }

    let threads = super::recon_common::positive_worker_count(
        params.threads,
        DEFAULT_THREADS,
        "ffuf",
    )?;
    args.push("-t".to_string());
    args.push(threads.to_string());

    let timeout = params.timeout.unwrap_or(DEFAULT_TIMEOUT);
    anyhow::ensure!(
        (1..=120).contains(&timeout),
        "ffuf timeout must be between 1 and 120 seconds; received {timeout}."
    );
    args.push("-timeout".to_string());
    args.push(timeout.to_string());

    args.push("-rate".to_string());
    args.push(rate_limit.to_string());
    args.push("-maxtime-job".to_string());
    args.push("120".to_string());

    if let Some(ref method) = params.method {
        args.push("-X".to_string());
        args.push(method.clone());
    }

    if let Some(ref data) = params.data {
        args.push("-d".to_string());
        args.push(data.clone());
    }

    let headers = params.headers.as_deref().unwrap_or_default();
    super::recon_common::append_default_user_agent_header(&mut args, headers);
    if let Some(ref headers) = params.headers {
        for header in headers {
            args.push("-H".to_string());
            args.push(header.clone());
        }
    }

    // ffuf has -c, not -nc. JSON lines in silent mode contain only findings,
    // with stable status/size metadata and no progress banner or ANSI escapes.
    let _ = params.no_color;
    args.extend(["-c=false", "-s", "-json"].into_iter().map(str::to_string));

    Ok(args)
}

fn format_ffuf_result(line: &str) -> Result<String> {
    let item: Value = serde_json::from_str(line)
        .map_err(|error| anyhow::anyhow!("ffuf returned invalid JSON result: {error}"))?;
    let url = item
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("ffuf result did not contain a URL"))?;
    let status = item.get("status").and_then(Value::as_u64).unwrap_or(0);
    let length = item.get("length").and_then(Value::as_u64).unwrap_or(0);
    let words = item.get("words").and_then(Value::as_u64).unwrap_or(0);
    Ok(format!("{status}  {url}  ({length} bytes, {words} words)"))
}

fn bounded_wordlist_line_count(path: &str) -> Result<usize> {
    use std::io::Read as _;

    let metadata = std::fs::metadata(path)?;
    anyhow::ensure!(
        metadata.len() <= MAX_WORDLIST_BYTES,
        "ffuf wordlist exceeds the 32 MiB validation limit; use a smaller wordlist."
    );
    let file = std::fs::File::open(path)?;
    let mut contents = String::with_capacity(metadata.len() as usize);
    file.take(MAX_WORDLIST_BYTES + 1)
        .read_to_string(&mut contents)?;
    anyhow::ensure!(
        contents.len() as u64 <= MAX_WORDLIST_BYTES,
        "ffuf wordlist grew beyond the 32 MiB validation limit while being read; retry with a stable smaller wordlist."
    );
    Ok(contents.lines().count())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_args_basic() {
        // `build_args` reads the wordlist to enforce the declared entry bound,
        // so the fixture must be a real file rather than a bare name.
        let dir = tempfile::tempdir().unwrap();
        let wordlist = dir.path().join("common.txt");
        std::fs::write(&wordlist, "admin\nlogin\napi\n").unwrap();
        let input = FfufInput {
            url: "https://example.com/FUZZ".to_string(),
            wordlist: Some(wordlist.to_string_lossy().into_owned()),
            extensions: None,
            threads: None,
            timeout: None,
            // A bounded rate is mandatory: unlimited enumeration is refused.
            rate_limit: Some(5),
            method: None,
            data: None,
            headers: None,
            no_color: false,
            max_entries: Some(5000),
        };
        let args = build_args(&input).expect("build_args");
        assert!(args.contains(&"-u".to_string()));
        assert!(args.contains(&"https://example.com/FUZZ".to_string()));
        assert!(args.contains(&"-w".to_string()));
        assert!(args.contains(&wordlist.to_string_lossy().into_owned()));
        // The advertised bound must actually reach the tool invocation.
        let rate_idx = args.iter().position(|a| a == "-rate").expect("-rate flag");
        assert_eq!(args[rate_idx + 1], "5");
    }

    #[test]
    fn no_color_uses_supported_ffuf_flags_and_structured_results() {
        let dir = tempfile::tempdir().unwrap();
        let wordlist = dir.path().join("words.txt");
        std::fs::write(&wordlist, "one\ntwo\n").unwrap();
        let input: FfufInput = serde_json::from_value(json!({
            "url": "http://example.com/FUZZ",
            "wordlist": wordlist.to_string_lossy(),
            "no_color": true,
            "max_entries": 100,
            "rate_limit": 5
        }))
        .unwrap();
        let args = build_args(&input).unwrap();
        assert!(!args.iter().any(|arg| arg == "-nc"));
        assert!(args.iter().any(|arg| arg == "-c=false"));
        assert!(args.iter().any(|arg| arg == "-json"));
        assert_eq!(
            format_ffuf_result(
                r#"{"url":"http://example.com/hit","status":200,"length":12,"words":2}"#
            )
            .unwrap(),
            "200  http://example.com/hit  (12 bytes, 2 words)"
        );
        assert!(format_ffuf_result("ffuf banner").is_err());
    }

    /// Regression: the old builder defaulted to the bare relative path
    /// `common.txt`, which does not exist in the agent's working directory,
    /// so the *default* ffuf call always failed. The wordlist is now
    /// mandatory and the failure is actionable.
    #[test]
    fn missing_wordlist_is_an_actionable_error() {
        let input = FfufInput {
            url: "https://example.com/FUZZ".to_string(),
            wordlist: None,
            extensions: None,
            threads: None,
            timeout: None,
            rate_limit: None,
            method: None,
            data: None,
            headers: None,
            no_color: false,
            max_entries: None,
        };
        let err = build_args(&input).expect_err("must require a wordlist");
        assert!(
            err.to_string().contains("wordlist"),
            "error should name the missing parameter: {err}"
        );
    }

    /// ffuf needs a `FUZZ` placeholder; without it the run is meaningless.
    #[test]
    fn url_without_fuzz_placeholder_is_rejected() {
        let input = FfufInput {
            url: "https://example.com/admin".to_string(),
            wordlist: Some("common.txt".to_string()),
            extensions: None,
            threads: None,
            timeout: None,
            rate_limit: None,
            method: None,
            data: None,
            headers: None,
            no_color: false,
            max_entries: Some(100),
        };
        assert!(build_args(&input).is_err());
    }
}
