use super::{Tool, ToolContext, ToolOutput};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

pub struct AnewTool;

#[derive(Deserialize)]
struct AnewInput {
    /// Input file
    input: String,
    /// Output file
    #[serde(default)]
    output: Option<String>,
    /// Append mode
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    append: bool,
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

#[async_trait]
impl Tool for AnewTool {
    fn name(&self) -> &str {
        "anew"
    }

    fn description(&self) -> &str {
        "Append-only deduplication tool. Use to merge and deduplicate URL/host lists from multiple sources."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["input"],
            "properties": {
                "intent": super::intent_schema_property(),
                "input": {
                    "type": "string",
                    "description": "Input file with entries (one per line)."
                },
                "output": {
                    "type": "string",
                    "description": "Output file path."
                },
                "append": {
                    "type": "boolean",
                    "description": "Append mode. Default: false."
                },
                "unique": {
                    "type": "boolean",
                    "description": "Only unique entries. Default: false."
                },
                "sort": {
                    "type": "boolean",
                    "description": "Sort output. Default: false."
                }
            }
        })
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        let params: AnewInput = normalize_anew_input(&input)?;
        let args = build_args(&params)?;

        let stdin =
            super::recon_common::read_list_input(&params.input).map_err(anyhow::Error::msg)?;
        let output = super::recon_common::run_bounded_with_stdin(
            "anew",
            &args,
            stdin,
            super::recon_common::DEFAULT_TOOL_TIMEOUT,
        )
        .await
        .map_err(|e| {
            if e.starts_with("failed to run") {
                anyhow::anyhow!("{e}. {}", super::recon_common::install_hint("anew"))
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
            return Err(anyhow::anyhow!("anew exited with error: {detail}"));
        }

        let shaped =
            super::recon_common::shape_output_lines(&output.stdout, params.sort, false, None);
        let total = shaped.len();
        let truncated = total > super::recon_common::MAX_OUTPUT_LINES;
        let lines: Vec<String> = shaped
            .into_iter()
            .take(super::recon_common::MAX_OUTPUT_LINES)
            .collect();

        let mut result = format!("anew found {} unique entries:\n\n", total);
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
            .with_title(format!("anew: {total} unique entries"))
            .with_metadata(json!(metadata)))
    }
}

impl AnewTool {
    pub fn new() -> Self {
        Self
    }
}

fn normalize_anew_input(input: &Value) -> Result<AnewInput> {
    if let Ok(params) = super::serde_coerce::from_value_ref::<AnewInput>(input) {
        return Ok(params);
    }
    let obj = input.as_object().ok_or_else(|| {
        anyhow::anyhow!("anew expects a JSON object with `input`, e.g. {{\"input\": \"urls.txt\"}}")
    })?;
    let input_val = ["input", "file", "i"]
        .iter()
        .find_map(|k| obj.get(*k).and_then(|v| v.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("missing field `input`. Provide the input as `input`."))?;
    Ok(AnewInput {
        input: input_val.to_string(),
        output: obj.get("output").and_then(|v| v.as_str()).map(String::from),
        append: obj.get("append").and_then(|v| v.as_bool()).unwrap_or(false),
        unique: obj.get("unique").and_then(|v| v.as_bool()).unwrap_or(false),
        sort: obj.get("sort").and_then(|v| v.as_bool()).unwrap_or(false),
    })
}

fn build_args(params: &AnewInput) -> Result<Vec<String>> {
    // Real anew contract: stdin is the candidate list, the optional
    // positional is the file to append new lines to. There are no
    // -a/-u/-s flags; append+unique are the tool's inherent semantics
    // and sort is shaped by the wrapper after capture.
    let mut args = Vec::new();
    if let Some(ref output) = params.output {
        args.push(output.clone());
    }
    let _ = (params.append, params.unique);
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_accepts_aliases() {
        for payload in [
            serde_json::json!({"input": "urls.txt"}),
            serde_json::json!({"file": "urls.txt"}),
        ] {
            let params = normalize_anew_input(&payload).expect("normalize");
            assert_eq!(params.input, "urls.txt");
        }
    }

    #[test]
    fn build_args_is_output_positional_only() {
        let params = normalize_anew_input(
            &serde_json::json!({"input":"urls.txt","output":"seen.txt","sort":true}),
        )
        .expect("normalize");
        assert_eq!(
            build_args(&params).expect("args"),
            vec!["seen.txt".to_string()]
        );
    }
}
