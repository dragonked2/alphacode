use super::{Tool, ToolContext, ToolOutput};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

pub struct GfTool;

#[derive(Deserialize)]
struct GfInput {
    /// Pattern name (e.g., 'xss', 'sqli', 'lfi', 'ssrf', 'rce', 'redirect', 'ssti')
    pattern: String,
    /// Input file or URL
    input: String,
    /// Case insensitive
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    case_insensitive: bool,
    /// Invert match
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    invert: bool,
    /// Max matches
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_usize_from_string_or_number"
    )]
    max_matches: Option<usize>,
    /// Output file
    #[serde(default)]
    output: Option<String>,
}

#[async_trait]
impl Tool for GfTool {
    fn name(&self) -> &str {
        "gf"
    }

    fn description(&self) -> &str {
        "Grep patterns for vulnerability discovery. Use to filter large URL lists for specific vulnerability patterns (XSS, SQLi, LFI, SSRF, RCE, etc.)."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["pattern", "input"],
            "properties": {
                "intent": super::intent_schema_property(),
                "pattern": {
                    "type": "string",
                    "description": "Pattern name (e.g., 'xss', 'sqli', 'lfi', 'ssrf', 'rce', 'redirect', 'ssti')."
                },
                "input": {
                    "type": "string",
                    "description": "Input file or URL."
                },
                "case_insensitive": {
                    "type": "boolean",
                    "description": "Case insensitive matching. Default: false."
                },
                "invert": {
                    "type": "boolean",
                    "description": "Invert match. Default: false."
                },
                "max_matches": {
                    "type": "integer",
                    "description": "Maximum matches to return."
                }
            }
        })
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        let params: GfInput = normalize_gf_input(&input)?;
        let args = build_args(&params)?;

        let stdin =
            super::recon_common::read_list_input(&params.input).map_err(anyhow::Error::msg)?;
        let output = super::recon_common::run_bounded_with_stdin(
            "gf",
            &args,
            stdin,
            super::recon_common::DEFAULT_TOOL_TIMEOUT,
        )
        .await
        .map_err(|e| {
            if e.starts_with("failed to run") {
                anyhow::anyhow!("{e}. {}", super::recon_common::install_hint("gf"))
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
            return Err(anyhow::anyhow!("gf exited with error: {detail}"));
        }

        let mut shaped =
            super::recon_common::shape_output_lines(&output.stdout, false, false, None);
        if params.invert {
            {
                let matched: std::collections::HashSet<String> = shaped.iter().cloned().collect();
                let stdin_text = String::from_utf8_lossy(
                    &super::recon_common::read_list_input(&params.input)
                        .map_err(anyhow::Error::msg)?,
                )
                .into_owned();
                shaped = stdin_text
                    .lines()
                    .map(|line| line.trim_end().to_string())
                    .filter(|line| !line.trim().is_empty() && !matched.contains(line))
                    .collect();
            }
        }
        if let Some(max) = params.max_matches {
            shaped.truncate(max);
        }
        if let Some(ref path) = params.output {
            super::recon_common::write_output_lines(path, &shaped).map_err(anyhow::Error::msg)?;
        }
        let total = shaped.len();
        let truncated = total > super::recon_common::MAX_OUTPUT_LINES;
        let lines: Vec<String> = shaped
            .into_iter()
            .take(super::recon_common::MAX_OUTPUT_LINES)
            .collect();

        let mut result = format!(
            "gf found {} matches for pattern '{}':\n\n",
            total, params.pattern
        );
        for line in &lines {
            result.push_str(line);
            result.push('\n');
        }
        result.push_str(&super::recon_common::truncation_notice(lines.len(), total));

        let mut metadata = HashMap::new();
        metadata.insert("pattern".to_string(), json!(params.pattern));
        metadata.insert("input".to_string(), json!(params.input));
        metadata.insert("count".to_string(), json!(lines.len()));
        metadata.insert("total_found".to_string(), json!(total));
        metadata.insert("truncated".to_string(), json!(truncated));

        Ok(ToolOutput::new(result)
            .with_title(format!("gf: {total} matches"))
            .with_metadata(json!(metadata)))
    }
}

impl GfTool {
    pub fn new() -> Self {
        Self
    }
}

fn normalize_gf_input(input: &Value) -> Result<GfInput> {
    if let Ok(params) = super::serde_coerce::from_value_ref::<GfInput>(input) {
        return Ok(params);
    }
    let obj = input.as_object().ok_or_else(|| {
        anyhow::anyhow!(
            "gf expects a JSON object with `pattern` and `input`, e.g. {{\"pattern\": \"xss\", \"input\": \"urls.txt\"}}"
        )
    })?;
    let pattern = ["pattern", "p", "name"]
        .iter()
        .find_map(|k| obj.get(*k).and_then(|v| v.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!("missing field `pattern`. Provide the pattern name as `pattern`.")
        })?;
    let input_val = ["input", "file", "i", "url"]
        .iter()
        .find_map(|k| obj.get(*k).and_then(|v| v.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("missing field `input`. Provide the input as `input`."))?;
    Ok(GfInput {
        pattern: pattern.to_string(),
        input: input_val.to_string(),
        case_insensitive: obj
            .get("case_insensitive")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        invert: obj.get("invert").and_then(|v| v.as_bool()).unwrap_or(false),
        max_matches: obj
            .get("max_matches")
            .and_then(|v| v.as_u64())
            .and_then(|n| usize::try_from(n).ok()),
        output: obj.get("output").and_then(|v| v.as_str()).map(String::from),
    })
}

fn build_args(params: &GfInput) -> Result<Vec<String>> {
    // Real gf contract: pattern name positional, candidate lines on
    // stdin. Invert/max/output are wrapper-side shaping; passing
    // grep-style -i/-v/-m/-o through gf is version-dependent.
    if params.case_insensitive {
        anyhow::bail!(
            "gf patterns carry their own case sensitivity; case_insensitive cannot widen a pattern match — use a pattern defined with (?i) or filter with alphagrep"
        );
    }
    Ok(vec![params.pattern.clone()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_accepts_aliases() {
        for payload in [
            serde_json::json!({"pattern": "xss", "input": "urls.txt"}),
            serde_json::json!({"p": "xss", "file": "urls.txt"}),
        ] {
            let params = normalize_gf_input(&payload).expect("normalize");
            assert_eq!(params.pattern, "xss");
            assert_eq!(params.input, "urls.txt");
        }
    }

    #[test]
    fn build_args_is_pattern_positional_only() {
        let params = normalize_gf_input(&serde_json::json!({"pattern":"xss","input":"urls.txt"}))
            .expect("normalize");
        assert_eq!(build_args(&params).expect("args"), vec!["xss".to_string()]);
    }
}
