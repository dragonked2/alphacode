use super::{Tool, ToolContext, ToolOutput};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

const DEFAULT_THREADS: usize = 100;
const DEFAULT_TIMEOUT: u64 = 5;

pub struct DnsxTool;

#[derive(Deserialize)]
struct DnsxInput {
    #[serde(default)]
    list: Option<String>,
    #[serde(default)]
    targets: Vec<String>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    a: bool,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    aaaa: bool,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    cname: bool,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    mx: bool,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    ns: bool,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    ptr: bool,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    soa: bool,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    txt: bool,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    srv: bool,
    #[serde(default)]
    resolvers: Option<String>,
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
        deserialize_with = "super::serde_coerce::opt_u32_from_string_or_number"
    )]
    retry: Option<u32>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    resp: bool,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    json_output: bool,
}

#[async_trait]
impl Tool for DnsxTool {
    fn name(&self) -> &str {
        "dnsx"
    }

    fn description(&self) -> &str {
        "DNS resolution tool. Resolves domains and extracts DNS records including A, AAAA, CNAME, MX, NS, TXT, and more."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "intent": super::intent_schema_property(),
                "targets": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Array of domains to resolve, e.g. [\"example.com\", \"test.example.com\"]. Use this for domains; list is only for a file path."
                },
                "list": {
                    "type": "string",
                    "description": "Path to an existing file containing domains (one per line). NOT a domain or flag string: pass domains themselves in targets (array), e.g. targets=[\"example.com\"]."
                },
                "a": {
                    "type": "boolean",
                    "description": "Resolve A records. Default: false."
                },
                "aaaa": {
                    "type": "boolean",
                    "description": "Resolve AAAA records. Default: false."
                },
                "cname": {
                    "type": "boolean",
                    "description": "Resolve CNAME records. Default: false."
                },
                "mx": {
                    "type": "boolean",
                    "description": "Resolve MX records. Default: false."
                },
                "ns": {
                    "type": "boolean",
                    "description": "Resolve NS records. Default: false."
                },
                "ptr": {
                    "type": "boolean",
                    "description": "Resolve PTR records. Default: false."
                },
                "txt": {
                    "type": "boolean",
                    "description": "Resolve TXT records. Default: false."
                },
                "resolvers": {
                    "type": "string",
                    "description": "Custom DNS resolver list file."
                },
                "threads": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": super::recon_common::MAX_RECON_WORKERS,
                    "description": "Number of concurrent threads (1 to 500). Default: 100."
                },
                "timeout": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": super::recon_common::MAX_RECON_TIMEOUT_SECS,
                    "description": "DNS query timeout in seconds (1 to 300). Default: 5."
                }
            }
        })
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        let params: DnsxInput = serde_json::from_value(input)?;
        let args = build_args(&params)?;

        let output = super::recon_common::run_bounded(
            "dnsx",
            &args,
            super::recon_common::DEFAULT_TOOL_TIMEOUT,
        )
        .await
        .map_err(|e| {
            if e.starts_with("failed to run") {
                anyhow::anyhow!("{e}. {}", super::recon_common::install_hint("dnsx"))
            } else {
                anyhow::anyhow!("{e}")
            }
        })?;

        if !output.status.success() {
            return Err(anyhow::anyhow!(
                "{}",
                super::recon_common::describe_failure("dnsx", &output)
            ));
        }

        let (lines, total, truncated) = super::recon_common::parse_lines(&output.stdout);

        // Zero resolutions is a failed task, not a completed one: the
        // tool's declared output (resolutions) does not exist. The
        // v1.1.36 orchestrate run counted dnsx as its single
        // "completed" task when the binary had only printed its version
        // banner for an unresolvable input — banner output is not
        // completion.
        if total == 0 {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let diagnostics = stderr.trim();
            if diagnostics.is_empty() {
                return Err(anyhow::anyhow!(
                    "dnsx resolved 0 domains: no input produced a DNS record"
                ));
            }
            return Err(anyhow::anyhow!(
                "dnsx resolved 0 domains; diagnostics: {}",
                crate::alphacode_core::util::truncate_str(diagnostics, 500)
            ));
        }

        let mut result = format!("dnsx resolved {} domains:\n\n", total);

        for line in &lines {
            result.push_str(line);
            result.push('\n');
        }
        result.push_str(&super::recon_common::truncation_notice(lines.len(), total));

        // dnsx reports per-source resolution problems on stderr while still
        // exiting 0. Discarding stderr on success made a total failure look
        // like a clean "resolved 0 domains" result.
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !stderr.trim().is_empty() {
            result.push_str(&format!(
                "\n[dnsx diagnostics: {}]",
                crate::alphacode_core::util::truncate_str(stderr.trim(), 500)
            ));
        }

        let mut metadata = HashMap::new();
        metadata.insert("count".to_string(), json!(lines.len()));
        metadata.insert("total_found".to_string(), json!(total));
        metadata.insert("truncated".to_string(), json!(truncated));
        metadata.insert("a".to_string(), json!(params.a));
        metadata.insert("aaaa".to_string(), json!(params.aaaa));
        metadata.insert("cname".to_string(), json!(params.cname));
        metadata.insert("txt".to_string(), json!(params.txt));
        metadata.insert(
            "threads".to_string(),
            json!(params.threads.unwrap_or(DEFAULT_THREADS)),
        );

        Ok(ToolOutput::new(result)
            .with_title(format!("dnsx: {total} domains resolved"))
            .with_metadata(json!(metadata)))
    }
}

impl DnsxTool {
    pub fn new() -> Self {
        Self
    }
}

/// `list` is a file path, not a domain or flag string. Garbage like "- a"
/// (a flag fragment pasted into the wrong field) used to reach dnsx as a
/// filename; reject it with the targets hint instead.
fn validate_list_arg(list: &str) -> Result<String> {
    let trimmed = list.trim();
    if trimmed.starts_with('-') || trimmed.contains(char::is_whitespace) {
        anyhow::bail!(
            "dnsx `list` must be a path to an existing file of domains (one per line), \
             got `{list}`. Pass domains themselves in `targets` (array), \
             e.g. targets=[\"example.com\"]."
        );
    }
    super::recon_common::validate_file_arg(list, "list").map_err(|error| {
        anyhow::anyhow!(
            "{error}. `list` is a file path; pass domains in `targets` (array) instead."
        )
    })
}

fn build_args(params: &DnsxInput) -> Result<Vec<String>> {
    let mut args = Vec::new();

    if let Some(ref list) = params.list {
        args.push("-l".to_string());
        args.push(validate_list_arg(list)?);
    } else if !params.targets.is_empty() {
        // -d starts wordlist-based brute forcing and requires -w. Ordinary
        // explicit targets belong to -l, which also accepts comma-separated hosts.
        let mut joined = String::new();
        for (i, target) in params.targets.iter().enumerate() {
            let t = super::recon_common::validate_target(target)?;
            if i > 0 {
                joined.push(',');
            }
            joined.push_str(&t);
        }
        args.push("-l".to_string());
        args.push(joined);
    }

    if params.a {
        args.push("-a".to_string());
    }
    if params.aaaa {
        args.push("-aaaa".to_string());
    }
    if params.cname {
        args.push("-cname".to_string());
    }
    if params.mx {
        args.push("-mx".to_string());
    }
    if params.ns {
        args.push("-ns".to_string());
    }
    if params.ptr {
        args.push("-ptr".to_string());
    }
    if params.soa {
        args.push("-soa".to_string());
    }
    if params.txt {
        args.push("-txt".to_string());
    }
    if params.srv {
        args.push("-srv".to_string());
    }

    if let Some(ref resolvers) = params.resolvers {
        args.push("-r".to_string());
        args.push(resolvers.clone());
    }

    let threads =
        super::recon_common::positive_worker_count(params.threads, DEFAULT_THREADS, "dnsx")?;
    args.push("-threads".to_string());
    args.push(threads.to_string());

    let timeout = super::recon_common::recon_timeout_secs(params.timeout, DEFAULT_TIMEOUT, "dnsx")?;
    args.push("-timeout".to_string());
    args.push(timeout.to_string());

    if let Some(retry) = params.retry {
        args.push("-retry".to_string());
        args.push(retry.to_string());
    }

    if params.resp {
        args.push("-resp".to_string());
    }
    if params.json_output {
        args.push("-json".to_string());
    }

    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_args_with_list() {
        let list_file = tempfile::NamedTempFile::new().expect("list fixture");
        let list_path = list_file.path().to_string_lossy().into_owned();
        let input = DnsxInput {
            list: Some(list_path.clone()),
            targets: vec![],
            a: true,
            aaaa: false,
            cname: false,
            mx: false,
            ns: false,
            ptr: false,
            soa: false,
            txt: false,
            srv: false,
            resolvers: None,
            threads: None,
            timeout: None,
            retry: None,
            resp: false,
            json_output: false,
        };
        let args = build_args(&input).expect("build_args");
        assert!(args.contains(&"-l".to_string()));
        assert!(args.contains(&list_path));
        assert!(args.contains(&"-a".to_string()));
    }

    /// -d requires a brute-force wordlist; explicit hosts use -l instead.
    #[test]
    fn targets_use_list_flag_without_requiring_a_wordlist() {
        let input = DnsxInput {
            list: None,
            targets: vec!["example.com".to_string(), "test.example.com".to_string()],
            a: true,
            aaaa: false,
            cname: false,
            mx: false,
            ns: false,
            ptr: false,
            soa: false,
            txt: false,
            srv: false,
            resolvers: None,
            threads: None,
            timeout: None,
            retry: None,
            resp: false,
            json_output: false,
        };
        let args = build_args(&input).expect("build_args");
        assert!(
            !args.contains(&"-target".to_string()),
            "-target is not a dnsx flag: {args:?}"
        );
        assert!(
            !args.contains(&"-d".to_string()),
            "-d requires -w: {args:?}"
        );
        let d = args.iter().position(|a| a == "-l").expect("-l present");
        assert_eq!(args[d + 1], "example.com,test.example.com");
    }

    #[test]
    fn garbage_list_value_is_rejected_with_targets_hint() {
        for garbage in ["- a", "-a", "example.com test.example.com"] {
            let err = validate_list_arg(garbage).unwrap_err().to_string();
            assert!(err.contains("targets"), "{garbage}: {err}");
        }
        let missing = validate_list_arg("/nonexistent/domains.txt")
            .unwrap_err()
            .to_string();
        assert!(missing.contains("targets"), "{missing}");
    }

    #[test]
    fn flag_like_target_is_rejected() {
        let base = DnsxInput {
            list: None,
            targets: vec!["-json".to_string()],
            a: true,
            aaaa: false,
            cname: false,
            mx: false,
            ns: false,
            ptr: false,
            soa: false,
            txt: false,
            srv: false,
            resolvers: None,
            threads: None,
            timeout: None,
            retry: None,
            resp: false,
            json_output: false,
        };
        assert!(build_args(&base).is_err());
    }
}
