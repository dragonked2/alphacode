use super::{Tool, ToolContext, ToolOutput};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

pub struct GospiderTool;

#[derive(Deserialize)]
struct GospiderInput {
    /// Target URL(s)
    url: Vec<String>,
    /// Depth
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_usize_from_string_or_number"
    )]
    depth: Option<usize>,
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
    /// Follow redirects
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    follow_redirects: bool,
    /// JSON output
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    json: bool,
    /// Silent
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    silent: bool,
    /// Scope
    #[serde(default)]
    scope: Option<String>,
    /// Exclude
    #[serde(default)]
    exclude: Vec<String>,
    /// Include
    #[serde(default)]
    include: Vec<String>,
    /// Headers
    #[serde(default)]
    headers: Vec<String>,
    /// Cookies
    #[serde(default)]
    cookies: Option<String>,
    /// User agent
    #[serde(default)]
    user_agent: Option<String>,
    /// Proxy
    #[serde(default)]
    proxy: Option<String>,
    /// Wayback
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    wayback: bool,
    /// JSLuice
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    jsluice: bool,
    /// Robots.txt
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    robots: bool,
    /// Sitemap.xml
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    sitemap: bool,
    /// Favicon
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    favicon: bool,
    /// Security.txt
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    security_txt: bool,
    /// Subdomains
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    subdomains: bool,
    /// Other sources
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    other_sources: bool,
    /// Include subdomains
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    include_subdomains: bool,
}

#[async_trait]
impl Tool for GospiderTool {
    fn name(&self) -> &str {
        "gospider"
    }

    fn description(&self) -> &str {
        "Fast web spider. Use to crawl web applications and extract URLs, forms, and endpoints. Supports JavaScript parsing and multiple sources."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["url"],
            "properties": {
                "intent": super::intent_schema_property(),
                "url": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Target URLs to crawl."
                },
                "depth": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": super::recon_common::MAX_RECON_DEPTH,
                    "description": "Crawl depth (0 to 20). Default: 2."
                },
                "threads": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": super::recon_common::MAX_RECON_WORKERS,
                    "description": "Concurrent threads (1 to 500). Default: 10."
                },
                "timeout": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": super::recon_common::MAX_RECON_TIMEOUT_SECS,
                    "description": "Request timeout in seconds (1 to 300)."
                },
                "follow_redirects": {
                    "type": "boolean",
                    "description": "Follow redirects. Default: false."
                },
                "wayback": {
                    "type": "boolean",
                    "description": "Include Wayback Machine URLs. Default: false."
                },
                "jsluice": {
                    "type": "boolean",
                    "description": "Parse JavaScript files. Default: false."
                },
                "subdomains": {
                    "type": "boolean",
                    "description": "Include subdomains. Default: false."
                }
            }
        })
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        let params: GospiderInput = normalize_gospider_input(&input)?;
        if params.url.is_empty() {
            return Err(anyhow::anyhow!(
                "gospider needs targets: provide `url` (array of URLs)"
            ));
        }
        let args = build_args(&params)?;

        let output = super::recon_common::run_bounded(
            "gospider",
            &args,
            super::recon_common::DEFAULT_TOOL_TIMEOUT,
        )
        .await
        .map_err(|e| {
            if e.starts_with("failed to run") {
                anyhow::anyhow!("{e}. {}", super::recon_common::install_hint("gospider"))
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
            return Err(anyhow::anyhow!("gospider exited with error: {detail}"));
        }

        let (lines, total, truncated) = super::recon_common::parse_lines(&output.stdout);

        let mut result = format!("gospider found {} URLs:\n\n", total);
        for line in &lines {
            result.push_str(line);
            result.push('\n');
        }
        result.push_str(&super::recon_common::truncation_notice(lines.len(), total));

        let mut metadata = HashMap::new();
        metadata.insert("count".to_string(), json!(lines.len()));
        metadata.insert("total_found".to_string(), json!(total));
        metadata.insert("truncated".to_string(), json!(truncated));

        Ok(ToolOutput::new(result)
            .with_title(format!("gospider: {total} URLs"))
            .with_metadata(json!(metadata)))
    }
}

impl GospiderTool {
    pub fn new() -> Self {
        Self
    }
}

fn normalize_gospider_input(input: &Value) -> Result<GospiderInput> {
    let mut params: GospiderInput =
        super::serde_coerce::from_value_ref(input).unwrap_or(GospiderInput {
            url: Vec::new(),
            depth: None,
            threads: None,
            timeout: None,
            follow_redirects: false,
            json: false,
            silent: false,
            scope: None,
            exclude: Vec::new(),
            include: Vec::new(),
            headers: Vec::new(),
            cookies: None,
            user_agent: None,
            proxy: None,
            wayback: false,
            jsluice: false,
            robots: false,
            sitemap: false,
            favicon: false,
            security_txt: false,
            subdomains: false,
            other_sources: false,
            include_subdomains: false,
        });
    if !params.url.is_empty() {
        return Ok(params);
    }
    let obj = match input.as_object() {
        Some(obj) => obj,
        None => return Ok(params),
    };
    let mut extra: Vec<String> = Vec::new();
    for key in ["url", "urls", "target", "targets", "u"] {
        if let Some(value) = obj.get(key) {
            if let Some(s) = value.as_str() {
                if !s.trim().is_empty() {
                    extra.push(s.trim().to_string());
                }
            } else if let Some(arr) = value.as_array() {
                for item in arr {
                    if let Some(s) = item.as_str()
                        && !s.trim().is_empty()
                    {
                        extra.push(s.trim().to_string());
                    }
                }
            }
        }
    }
    params.url.extend(extra);
    Ok(params)
}

fn build_args(params: &GospiderInput) -> Result<Vec<String>> {
    let mut args = Vec::new();

    for url in &params.url {
        args.push("-u".to_string());
        args.push(super::recon_common::validate_target(url)?);
    }

    if let Some(depth) = params.depth {
        let depth = super::recon_common::validate_recon_depth(depth, "gospider")?;
        args.push("-d".to_string());
        args.push(depth.to_string());
    }
    if let Some(threads) = params.threads {
        let threads = super::recon_common::positive_worker_count(Some(threads), 10, "gospider")?;
        args.push("-t".to_string());
        args.push(threads.to_string());
    }
    if let Some(timeout) = params.timeout {
        let timeout = super::recon_common::recon_timeout_secs(Some(timeout), 30, "gospider")?;
        args.push("-timeout".to_string());
        args.push(timeout.to_string());
    }
    if params.follow_redirects {
        args.push("-r".to_string());
    }
    if params.json {
        args.push("-j".to_string());
    }
    if params.silent {
        args.push("-s".to_string());
    }
    if let Some(ref scope) = params.scope {
        args.push("-scope".to_string());
        args.push(scope.clone());
    }
    for exclude in &params.exclude {
        args.push("-exclude".to_string());
        args.push(exclude.clone());
    }
    for include in &params.include {
        args.push("-include".to_string());
        args.push(include.clone());
    }
    for header in &params.headers {
        args.push("-h".to_string());
        args.push(header.clone());
    }
    if let Some(ref cookies) = params.cookies {
        args.push("-c".to_string());
        args.push(cookies.clone());
    }
    args.push("-ua".to_string());
    args.push(
        params
            .user_agent
            .as_deref()
            .unwrap_or(crate::alphacode_provider_core::ALPHACODE_USER_AGENT)
            .to_string(),
    );
    if let Some(ref proxy) = params.proxy {
        args.push("-p".to_string());
        args.push(proxy.clone());
    }
    if params.wayback {
        args.push("-wayback".to_string());
    }
    if params.jsluice {
        args.push("-jsluice".to_string());
    }
    if params.robots {
        args.push("-robots".to_string());
    }
    if params.sitemap {
        args.push("-sitemap".to_string());
    }
    if params.favicon {
        args.push("-favicon".to_string());
    }
    if params.security_txt {
        args.push("-securitytxt".to_string());
    }
    if params.subdomains {
        args.push("-subdomains".to_string());
    }
    if params.other_sources {
        args.push("-other-source".to_string());
    }
    if params.include_subdomains {
        args.push("-include-subdomains".to_string());
    }

    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_accepts_aliases() {
        for payload in [
            serde_json::json!({"url": "https://example.com"}),
            serde_json::json!({"target": "https://example.com"}),
        ] {
            let params = normalize_gospider_input(&payload).expect("normalize");
            assert!(!params.url.is_empty());
        }
    }
}
