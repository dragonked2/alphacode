use super::{Tool, ToolContext, ToolOutput};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

pub struct MegTool;

#[derive(Deserialize)]
struct MegInput {
    /// Input: URL or file path
    input: String,
    /// Output path
    #[serde(default)]
    output: Option<String>,
    /// Paths file (one path per line) — meg's required positional.
    #[serde(default)]
    paths: Option<String>,
    /// Depth
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_usize_from_string_or_number"
    )]
    depth: Option<usize>,
    /// Concurrent requests
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_usize_from_string_or_number"
    )]
    concurrency: Option<usize>,
    /// Timeout
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u64_from_string_or_number"
    )]
    timeout: Option<u64>,
    /// Follow redirects
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    follow_redirects: bool,
    /// Silent
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    silent: bool,
}

#[async_trait]
impl Tool for MegTool {
    fn name(&self) -> &str {
        "meg"
    }

    fn description(&self) -> &str {
        "URL extraction at scale. Fetches paths from a list of URLs and extracts all links. Use to build large URL lists for further analysis."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["input"],
            "properties": {
                "intent": super::intent_schema_property(),
                "input": {
                    "type": "string",
                    "description": "URL or file path with URLs (one per line)."
                },
                "output": {
                    "type": "string",
                    "description": "Output file path."
                },
                "depth": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": super::recon_common::MAX_RECON_DEPTH,
                    "description": "Crawl depth (0 to 20). Default: 2."
                },
                "concurrency": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": super::recon_common::MAX_RECON_WORKERS,
                    "description": "Concurrent requests (1 to 500). Default: 20."
                },
                "paths": {
                    "type": "string",
                    "description": "Paths file with one path per line (meg's required positional). Defaults to a single '/' path."
                },
                "follow_redirects": {
                    "type": "boolean",
                    "description": "Follow redirects. Default: false."
                }
            }
        })
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        let params: MegInput = normalize_meg_input(&input)?;
        let args = build_args(&params)?;

        let stdin =
            super::recon_common::read_list_input(&params.input).map_err(anyhow::Error::msg)?;
        let output = super::recon_common::run_bounded_with_stdin(
            "meg",
            &args,
            stdin,
            super::recon_common::DEFAULT_TOOL_TIMEOUT,
        )
        .await
        .map_err(|e| {
            if e.starts_with("failed to run") {
                anyhow::anyhow!("{e}. {}", super::recon_common::install_hint("meg"))
            } else {
                anyhow::anyhow!("{e}")
            }
        })?;

        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();

        if !output.status.success() {
            let detail = if stderr.is_empty() {
                if stdout.is_empty() {
                    "no output (binary exited non-zero with empty stderr)".to_string()
                } else {
                    crate::alphacode_core::util::truncate_str(&stdout, 500).to_string()
                }
            } else {
                crate::alphacode_core::util::truncate_str(&stderr, 500).to_string()
            };
            return Err(anyhow::anyhow!("meg exited with error: {detail}"));
        }

        let (lines, total, truncated) = super::recon_common::parse_lines(&output.stdout);

        let mut result = format!("meg found {} URLs:\n\n", total);
        for line in &lines {
            result.push_str(line);
            result.push('\n');
        }
        result.push_str(&super::recon_common::truncation_notice(lines.len(), total));

        let mut metadata = HashMap::new();
        metadata.insert("input".to_string(), json!(params.input));
        metadata.insert("count".to_string(), json!(lines.len()));
        metadata.insert("total_found".to_string(), json!(total));
        metadata.insert("truncated".to_string(), json!(truncated));

        Ok(ToolOutput::new(result)
            .with_title(format!("meg: {total} URLs"))
            .with_metadata(json!(metadata)))
    }
}

impl MegTool {
    pub fn new() -> Self {
        Self
    }
}

fn normalize_meg_input(input: &Value) -> Result<MegInput> {
    if let Ok(params) = super::serde_coerce::from_value_ref::<MegInput>(input) {
        return Ok(params);
    }
    let obj = input.as_object().ok_or_else(|| {
        anyhow::anyhow!(
            "meg expects a JSON object with `input`, e.g. {{\"input\": \"https://example.com\"}}"
        )
    })?;
    let input_val = ["input", "url", "target", "i"]
        .iter()
        .find_map(|k| obj.get(*k).and_then(|v| v.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("missing field `input`. Provide the input as `input`."))?;
    Ok(MegInput {
        input: input_val.to_string(),
        output: obj.get("output").and_then(|v| v.as_str()).map(String::from),
        paths: obj.get("paths").and_then(|v| v.as_str()).map(String::from),
        depth: obj
            .get("depth")
            .and_then(|v| v.as_u64())
            .and_then(|n| usize::try_from(n).ok()),
        concurrency: obj
            .get("concurrency")
            .and_then(|v| v.as_u64())
            .and_then(|n| usize::try_from(n).ok()),
        timeout: obj.get("timeout").and_then(|v| v.as_u64()),
        follow_redirects: obj
            .get("follow_redirects")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        silent: obj.get("silent").and_then(|v| v.as_bool()).unwrap_or(false),
    })
}

fn build_args(params: &MegInput) -> Result<Vec<String>> {
    // Real meg contract: `meg [flags] <paths-file>` with hosts on
    // stdin; flags are -c concurrency, -t timeout, -o output dir.
    // There is no --depth/--concurrency/--timeout/--follow-redirects/
    // --silent, and the old wrapper passed the hosts input as the
    // paths positional while stdin was nulled, so it fetched nothing.
    if let Some(depth) = params.depth {
        super::recon_common::validate_recon_depth(depth, "meg")?;
        if depth > 0 {
            anyhow::bail!(
                "meg has no crawl depth; it fetches each path in `paths` once per host. Use katana for depth crawling"
            );
        }
    }
    if params.follow_redirects {
        anyhow::bail!("meg does not follow redirects; use httpx/katana for redirect-aware probing");
    }
    let paths_file = match &params.paths {
        Some(paths) => paths.clone(),
        None => {
            // Default single-path probe so the documented required-only
            // schema still does real work instead of erroring.
            let path = std::env::temp_dir().join("alphacode-meg-paths.txt");
            std::fs::write(
                &path, "/
",
            )
            .map_err(|error| anyhow::anyhow!("could not write meg paths file: {error}"))?;
            path.display().to_string()
        }
    };
    let mut args = Vec::new();
    if let Some(concurrency) = params.concurrency {
        let concurrency = super::recon_common::positive_worker_count(Some(concurrency), 1, "meg")?;
        args.push("-c".to_string());
        args.push(concurrency.to_string());
    }
    if let Some(timeout) = params.timeout {
        let timeout = super::recon_common::recon_timeout_secs(Some(timeout), 10, "meg")?;
        args.push("-t".to_string());
        args.push(timeout.to_string());
    }
    if let Some(ref output) = params.output {
        args.push("-o".to_string());
        args.push(output.clone());
    }
    let _ = params.silent;
    args.push(paths_file);
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_accepts_aliases() {
        for payload in [
            serde_json::json!({"input": "https://example.com"}),
            serde_json::json!({"url": "https://example.com"}),
        ] {
            let params = normalize_meg_input(&payload).expect("normalize");
            assert_eq!(params.input, "https://example.com");
        }
    }

    #[test]
    fn build_args_uses_paths_positional_and_real_flags() {
        let params = normalize_meg_input(&serde_json::json!({"input":"hosts.txt","paths":"paths.txt","concurrency":10,"timeout":5})).expect("normalize");
        assert_eq!(
            build_args(&params).expect("args"),
            vec![
                "-c".to_string(),
                "10".to_string(),
                "-t".to_string(),
                "5".to_string(),
                "paths.txt".to_string()
            ]
        );
    }
}
