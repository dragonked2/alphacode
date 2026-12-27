use super::{Tool, ToolContext, ToolOutput};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

pub struct UnfurlTool;

#[derive(Deserialize)]
struct UnfurlInput {
    /// Input: URL or file path
    input: String,
    /// Mode: keys, values, domains, paths, format
    #[serde(default = "default_mode")]
    mode: String,
    /// Unique only
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    unique: bool,
    /// Sort
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    sort: bool,
}

fn default_mode() -> String {
    "format".to_string()
}

#[async_trait]
impl Tool for UnfurlTool {
    fn name(&self) -> &str {
        "unfurl"
    }

    fn description(&self) -> &str {
        "URL parsing and normalization tool. Extract domains, paths, query parameters from URLs. Use to analyze and normalize large URL lists from gau/waybackurls."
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
                "mode": {
                    "type": "string",
                    "enum": ["format", "keys", "values", "domains", "paths"],
                    "description": "Output mode. Default: 'format'."
                },
                "unique": {
                    "type": "boolean",
                    "description": "Only unique results. Default: false."
                },
                "sort": {
                    "type": "boolean",
                    "description": "Sort output. Default: false."
                }
            }
        })
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        let params: UnfurlInput = normalize_unfurl_input(&input)?;
        let args = build_args(&params)?;

        let stdin =
            super::recon_common::read_list_input(&params.input).map_err(anyhow::Error::msg)?;
        let output = super::recon_common::run_bounded_with_stdin(
            "unfurl",
            &args,
            stdin,
            super::recon_common::DEFAULT_TOOL_TIMEOUT,
        )
        .await
        .map_err(|e| {
            if e.starts_with("failed to run") {
                anyhow::anyhow!("{e}. {}", super::recon_common::install_hint("unfurl"))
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
            return Err(anyhow::anyhow!("unfurl exited with error: {detail}"));
        }

        let shaped =
            super::recon_common::shape_output_lines(&output.stdout, params.sort, false, None);
        let total = shaped.len();
        let truncated = total > super::recon_common::MAX_OUTPUT_LINES;
        let lines: Vec<String> = shaped
            .into_iter()
            .take(super::recon_common::MAX_OUTPUT_LINES)
            .collect();

        let mut result = format!("unfurl found {} results:\n\n", total);
        for line in &lines {
            result.push_str(line);
            result.push('\n');
        }
        result.push_str(&super::recon_common::truncation_notice(lines.len(), total));

        let mut metadata = HashMap::new();
        metadata.insert("input".to_string(), json!(params.input));
        metadata.insert("mode".to_string(), json!(params.mode));
        metadata.insert("count".to_string(), json!(lines.len()));
        metadata.insert("total_found".to_string(), json!(total));
        metadata.insert("truncated".to_string(), json!(truncated));

        Ok(ToolOutput::new(result)
            .with_title(format!("unfurl: {total} results"))
            .with_metadata(json!(metadata)))
    }
}

impl UnfurlTool {
    pub fn new() -> Self {
        Self
    }
}

fn normalize_unfurl_input(input: &Value) -> Result<UnfurlInput> {
    if let Ok(params) = super::serde_coerce::from_value_ref::<UnfurlInput>(input) {
        return Ok(params);
    }
    // `input` is the documented key, but models send `url`/`target` just as
    // often; both resolve to the same value here.
    let input_val = super::coerce_url_arg(input, "unfurl")?;
    // Remaining options are optional; a payload that was a bare URL string has
    // no object to read them from, so an empty map stands in for the defaults.
    let obj = input.as_object().cloned().unwrap_or_default();
    Ok(UnfurlInput {
        input: input_val.to_string(),
        mode: obj
            .get("mode")
            .and_then(|v| v.as_str())
            .unwrap_or("format")
            .to_string(),
        unique: obj.get("unique").and_then(|v| v.as_bool()).unwrap_or(false),
        sort: obj.get("sort").and_then(|v| v.as_bool()).unwrap_or(false),
    })
}

fn build_args(params: &UnfurlInput) -> Result<Vec<String>> {
    // Real unfurl contract: URLs on stdin, mode is the positional
    // (domains|paths|keys|values|keypairs|format <fmt>), -u is unique.
    // There is no -i/-m/-s; sort is wrapper-side shaping.
    let mut args = match params.mode.as_str() {
        "format" => vec!["format".to_string(), "%s://%d%p".to_string()],
        "domains" | "paths" | "keys" | "values" | "keypairs" => vec![params.mode.clone()],
        other => anyhow::bail!(
            "unfurl mode must be one of format, domains, paths, keys, values, keypairs; received {other}"
        ),
    };
    if params.unique {
        args.push("-u".to_string());
    }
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
            let params = normalize_unfurl_input(&payload).expect("normalize");
            assert_eq!(params.input, "https://example.com");
        }
    }

    #[test]
    fn build_args_uses_mode_positional() {
        let params = normalize_unfurl_input(
            &serde_json::json!({"input":"urls.txt","mode":"domains","unique":true}),
        )
        .expect("normalize");
        assert_eq!(
            build_args(&params).expect("args"),
            vec!["domains".to_string(), "-u".to_string()]
        );
        let bad = normalize_unfurl_input(&serde_json::json!({"input":"urls.txt","mode":"bogus"}))
            .expect("normalize");
        assert!(build_args(&bad).is_err());
    }
}
