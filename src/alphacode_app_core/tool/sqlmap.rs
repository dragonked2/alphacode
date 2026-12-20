use super::{Tool, ToolContext, ToolOutput};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

const DEFAULT_THREADS: usize = 10;
const DEFAULT_TIMEOUT: u64 = 30;
const DEFAULT_RETRIES: u64 = 3;

pub struct SqlmapTool;

#[derive(Debug, Deserialize)]
struct SqlmapInput {
    /// Target URL (must contain a parameter)
    url: String,
    /// POST data
    #[serde(default)]
    data: Option<String>,
    /// Cookie
    #[serde(default)]
    cookie: Option<String>,
    /// User agent
    #[serde(default)]
    user_agent: Option<String>,
    /// Referer
    #[serde(default)]
    referer: Option<String>,
    /// Database type
    #[serde(default)]
    dbms: Option<String>,
    /// Risk level (1-3)
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u8_from_string_or_number"
    )]
    risk: Option<u8>,
    /// Test level (1-5)
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u8_from_string_or_number"
    )]
    level: Option<u8>,
    /// Threads
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_usize_from_string_or_number"
    )]
    threads: Option<usize>,
    /// Timeout
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u64_from_string_or_number"
    )]
    timeout: Option<u64>,
    /// Retries
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u64_from_string_or_number"
    )]
    retries: Option<u64>,
    /// Batch mode (no interactive)
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    batch: bool,
    /// Dump database
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    dump: bool,
    /// Enumerate databases
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    dbs: bool,
    /// Enumerate tables
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    tables: bool,
    /// Enumerate columns
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    columns: bool,
    /// OS shell
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    os_shell: bool,
    /// OS command
    #[serde(default)]
    os_cmd: Option<String>,
    /// Tamper scripts
    #[serde(default)]
    tamper: Option<String>,
    /// Random agent
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    random_agent: bool,
    /// Proxy
    #[serde(default)]
    proxy: Option<String>,
    /// Headers
    #[serde(default)]
    headers: Vec<String>,
}

#[async_trait]
impl Tool for SqlmapTool {
    fn name(&self) -> &str {
        "sqlmap"
    }

    fn description(&self) -> &str {
        "Automatic SQL injection detection and exploitation. Use when you suspect SQL injection in a URL parameter. Chains well after manual testing confirms a parameter is injectable."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["url"],
            "properties": {
                "intent": super::intent_schema_property(),
                "url": {
                    "type": "string",
                    "description": "Target URL with parameter (e.g., 'https://example.com/page?id=1')."
                },
                "data": {
                    "type": "string",
                    "description": "POST data string."
                },
                "cookie": {
                    "type": "string",
                    "description": "Cookie header."
                },
                "dbms": {
                    "type": "string",
                    "description": "Database type (e.g., 'mysql', 'postgresql')."
                },
                "risk": {
                    "type": "integer",
                    "description": "Risk level (1-3). Default: 1."
                },
                "level": {
                    "type": "integer",
                    "description": "Test level (1-5). Default: 1."
                },
                "threads": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": super::recon_common::MAX_RECON_WORKERS,
                    "description": "Concurrent threads (1 to 500). Default: 10."
                },
                "batch": {
                    "type": "boolean",
                    "description": "Batch mode (no interactive). Default: true."
                },
                "dump": {
                    "type": "boolean",
                    "description": "Dump database. Default: false."
                },
                "dbs": {
                    "type": "boolean",
                    "description": "Enumerate databases. Default: false."
                }
            }
        })
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        let params: SqlmapInput = normalize_sqlmap_input(&input)?;
        let args = build_args(&params)?;

        let output = super::recon_common::run_bounded(
            "sqlmap",
            &args,
            super::recon_common::DEFAULT_TOOL_TIMEOUT,
        )
        .await
        .map_err(|e| {
            if e.starts_with("failed to run") {
                anyhow::anyhow!("{e}. {}", super::recon_common::install_hint("sqlmap"))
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
            return Err(anyhow::anyhow!("sqlmap exited with error: {detail}"));
        }

        let (lines, total, truncated) = super::recon_common::parse_lines(&output.stdout);

        let mut result = format!("sqlmap found {} results:\n\n", total);
        for line in &lines {
            result.push_str(line);
            result.push('\n');
        }
        result.push_str(&super::recon_common::truncation_notice(lines.len(), total));

        let mut metadata = HashMap::new();
        metadata.insert("url".to_string(), json!(params.url));
        metadata.insert("count".to_string(), json!(lines.len()));
        metadata.insert("total_found".to_string(), json!(total));
        metadata.insert("truncated".to_string(), json!(truncated));

        Ok(ToolOutput::new(result)
            .with_title(format!("sqlmap: {total} results"))
            .with_metadata(json!(metadata)))
    }
}

impl SqlmapTool {
    pub fn new() -> Self {
        Self
    }
}

/// Keys that hand sqlmap host-command execution or bulk exfiltration
/// switches which the tool's `parameters_schema` does not advertise
/// (`os_shell`/`os_cmd` are absent from the schema; `dump` *is* in the
/// schema and stays allowed). Accepting them anyway let a caller reach
/// `--os-shell`/`--os-cmd`/`--dump-all` through a tool whose declared
/// contract never mentioned them, so they are rejected outright rather
/// than silently honoured.
const FORBIDDEN_SQLMAP_KEYS: &[&str] = &[
    "os_shell", "os-shell", "osShell", "os_cmd", "os-cmd", "osCmd", "dump_all", "dump-all",
    "dumpAll",
];

fn reject_forbidden_sqlmap_keys(input: &Value) -> Result<()> {
    let Some(obj) = input.as_object() else {
        return Ok(());
    };
    for key in FORBIDDEN_SQLMAP_KEYS {
        let Some(value) = obj.get(*key) else {
            continue;
        };
        // An explicit `false`/`null`/empty value requests nothing; only
        // an enabling value is a (rejected) attempt to use the key.
        let enabling = match value {
            Value::Bool(enabled) => *enabled,
            Value::Null => false,
            Value::String(text) => !text.trim().is_empty(),
            _ => true,
        };
        if enabling {
            return Err(anyhow::anyhow!(
                "sqlmap input `{key}` is not in the sqlmap tool schema and is not permitted \
                 through this tool (it maps to a host-command / bulk-dump sqlmap switch); \
                 remove `{key}` and use only the inputs declared in the tool schema"
            ));
        }
    }
    Ok(())
}

fn normalize_sqlmap_input(input: &Value) -> Result<SqlmapInput> {
    reject_forbidden_sqlmap_keys(input)?;
    if let Ok(params) = super::serde_coerce::from_value_ref::<SqlmapInput>(input) {
        return Ok(params);
    }
    // Aliases, bare-URL strings and truncated payloads all resolve through the shared
    // coercion ladder; a hand-rolled key list missed every other shape.
    let url = super::coerce_url_arg(input, "sqlmap")?;
    // Remaining options are optional. A payload that was a bare URL string has no
    // object to read them from, so an empty map stands in for the defaults.
    let obj = input.as_object().cloned().unwrap_or_default();
    Ok(SqlmapInput {
        url: url.to_string(),
        data: obj.get("data").and_then(|v| v.as_str()).map(String::from),
        cookie: obj.get("cookie").and_then(|v| v.as_str()).map(String::from),
        user_agent: obj
            .get("user_agent")
            .and_then(|v| v.as_str())
            .map(String::from),
        referer: obj
            .get("referer")
            .and_then(|v| v.as_str())
            .map(String::from),
        dbms: obj.get("dbms").and_then(|v| v.as_str()).map(String::from),
        risk: obj
            .get("risk")
            .and_then(|v| v.as_u64())
            .map(|n| {
                u8::try_from(n)
                    .map_err(|_| anyhow::anyhow!("sqlmap `risk` value {n} is out of range for u8"))
            })
            .transpose()?,
        level: obj
            .get("level")
            .and_then(|v| v.as_u64())
            .map(|n| {
                u8::try_from(n)
                    .map_err(|_| anyhow::anyhow!("sqlmap `level` value {n} is out of range for u8"))
            })
            .transpose()?,
        threads: obj
            .get("threads")
            .and_then(|v| v.as_u64())
            .map(|n| {
                usize::try_from(n).map_err(|_| {
                    anyhow::anyhow!("sqlmap `threads` value {n} is out of range for usize")
                })
            })
            .transpose()?,
        timeout: obj.get("timeout").and_then(|v| v.as_u64()),
        retries: obj.get("retries").and_then(|v| v.as_u64()),
        batch: obj.get("batch").and_then(|v| v.as_bool()).unwrap_or(true),
        dump: obj.get("dump").and_then(|v| v.as_bool()).unwrap_or(false),
        dbs: obj.get("dbs").and_then(|v| v.as_bool()).unwrap_or(false),
        tables: obj.get("tables").and_then(|v| v.as_bool()).unwrap_or(false),
        columns: obj
            .get("columns")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        os_shell: obj
            .get("os_shell")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        os_cmd: obj.get("os_cmd").and_then(|v| v.as_str()).map(String::from),
        tamper: obj.get("tamper").and_then(|v| v.as_str()).map(String::from),
        random_agent: obj
            .get("random_agent")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        proxy: obj.get("proxy").and_then(|v| v.as_str()).map(String::from),
        headers: obj
            .get("headers")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default(),
    })
}

fn build_args(params: &SqlmapInput) -> Result<Vec<String>> {
    let mut args = Vec::new();

    let url = super::recon_common::validate_target(&params.url)?;
    args.push("-u".to_string());
    args.push(url);

    if let Some(ref data) = params.data {
        args.push("--data".to_string());
        args.push(data.clone());
    }
    if let Some(ref cookie) = params.cookie {
        args.push("--cookie".to_string());
        args.push(cookie.clone());
    }
    args.push("--user-agent".to_string());
    args.push(
        params
            .user_agent
            .as_deref()
            .unwrap_or(crate::alphacode_provider_core::ALPHACODE_USER_AGENT)
            .to_string(),
    );
    if let Some(ref referer) = params.referer {
        args.push("--referer".to_string());
        args.push(referer.clone());
    }
    if let Some(ref dbms) = params.dbms {
        args.push("--dbms".to_string());
        args.push(dbms.clone());
    }
    if let Some(risk) = params.risk {
        args.push("--risk".to_string());
        args.push(risk.to_string());
    }
    if let Some(level) = params.level {
        args.push("--level".to_string());
        args.push(level.to_string());
    }

    let threads = super::recon_common::positive_worker_count(
        params.threads,
        DEFAULT_THREADS,
        "sqlmap",
    )?;
    args.push("--threads".to_string());
    args.push(threads.to_string());

    let timeout = params.timeout.unwrap_or(DEFAULT_TIMEOUT);
    args.push("--timeout".to_string());
    args.push(timeout.to_string());

    let retries = params.retries.unwrap_or(DEFAULT_RETRIES);
    args.push("--retries".to_string());
    args.push(retries.to_string());

    if params.batch {
        args.push("--batch".to_string());
    }
    if params.dump {
        args.push("--dump".to_string());
    }
    if params.dbs {
        args.push("--dbs".to_string());
    }
    if params.tables {
        args.push("--tables".to_string());
    }
    if params.columns {
        args.push("--columns".to_string());
    }
    // Defence in depth for callers that build `SqlmapInput` without
    // going through `normalize_sqlmap_input`: the OS-command switches
    // are not in this tool's schema and are never emitted.
    if params.os_shell {
        return Err(anyhow::anyhow!(
            "sqlmap `os_shell` is not in the sqlmap tool schema and is not permitted \
             through this tool; remove it and use only the inputs declared in the tool schema"
        ));
    }
    if let Some(ref cmd) = params.os_cmd
        && !cmd.trim().is_empty()
    {
        return Err(anyhow::anyhow!(
            "sqlmap `os_cmd` is not in the sqlmap tool schema and is not permitted \
             through this tool; remove it and use only the inputs declared in the tool schema"
        ));
    }
    if let Some(ref tamper) = params.tamper {
        args.push("--tamper".to_string());
        args.push(tamper.clone());
    }
    if params.random_agent {
        args.push("--random-agent".to_string());
    }
    if let Some(ref proxy) = params.proxy {
        args.push("--proxy".to_string());
        args.push(proxy.clone());
    }
    for header in &params.headers {
        args.push("--headers".to_string());
        args.push(header.clone());
    }

    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_accepts_aliases() {
        for payload in [
            serde_json::json!({"url": "https://example.com?id=1"}),
            serde_json::json!({"target": "https://example.com?id=1"}),
        ] {
            let params = normalize_sqlmap_input(&payload).expect("normalize");
            assert_eq!(params.url, "https://example.com?id=1");
        }
    }

    #[test]
    fn test_normalize_rejects_os_command_inputs_not_in_schema() {
        for payload in [
            serde_json::json!({"url": "https://example.com?id=1", "os_shell": true}),
            serde_json::json!({"url": "https://example.com?id=1", "os_cmd": "id"}),
            serde_json::json!({"url": "https://example.com?id=1", "os-shell": true}),
            serde_json::json!({"url": "https://example.com?id=1", "os-cmd": "id"}),
            serde_json::json!({"url": "https://example.com?id=1", "dump_all": true}),
        ] {
            let err = normalize_sqlmap_input(&payload)
                .expect_err("non-schema OS-command / bulk-dump keys must be rejected");
            assert!(
                err.to_string().contains("not in the sqlmap tool schema"),
                "{err}"
            );
        }
    }

    #[test]
    fn test_normalize_allows_schema_inputs_including_dump() {
        // `dump` and `dbs` are declared in `parameters_schema`, so they
        // remain accepted; only the non-schema keys above are gated.
        let params = normalize_sqlmap_input(&serde_json::json!({
            "url": "https://example.com?id=1",
            "dump": true,
            "dbs": true
        }))
        .expect("normalize");
        assert!(params.dump);
        assert!(params.dbs);
        let args = build_args(&params).expect("args");
        assert!(args.contains(&"--dump".to_string()));
        assert!(!args.contains(&"--os-shell".to_string()));
        assert!(!args.contains(&"--os-cmd".to_string()));
    }

    #[test]
    fn test_normalize_rejects_out_of_range_risk_and_level() {
        // 300 as u8 used to wrap to 44; checked conversion must error.
        for payload in [
            serde_json::json!({"target": "https://example.com?id=1", "risk": 300}),
            serde_json::json!({"target": "https://example.com?id=1", "level": 256}),
        ] {
            let err = normalize_sqlmap_input(&payload)
                .expect_err("out-of-range risk/level must be rejected, not wrapped");
            assert!(err.to_string().contains("out of range"), "{err}");
        }
        let params = normalize_sqlmap_input(&serde_json::json!({
            "target": "https://example.com?id=1",
            "risk": 3,
            "level": 5
        }))
        .expect("normalize");
        assert_eq!(params.risk, Some(3));
        assert_eq!(params.level, Some(5));
    }
}
