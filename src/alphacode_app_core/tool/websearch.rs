use super::{Tool, ToolContext, ToolOutput};
use crate::alphacode_app_core::config::WebSearchEngine;
use anyhow::{Context as _, Result};
use async_trait::async_trait;
use futures::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

const MAX_SEARCH_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const MAX_SEARCH_QUERY_CHARS: usize = 2_000;
const MAX_BING_MARKET_CHARS: usize = 64;
const SEARCH_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// Read a search response with a hard decoded-body cap. `Response::text/json`
/// buffers the whole body before parsing, so checking size afterward would not
/// protect memory from a broken or hostile search endpoint.
async fn read_search_response(response: reqwest::Response, engine: &str) -> Result<Vec<u8>> {
    if let Some(length) = response.content_length()
        && length > MAX_SEARCH_RESPONSE_BYTES as u64
    {
        anyhow::bail!("{engine} response exceeded the 2 MiB limit ({length} bytes)");
    }

    let mut body = Vec::with_capacity(
        response
            .content_length()
            .and_then(|length| usize::try_from(length).ok())
            .unwrap_or(0)
            .min(MAX_SEARCH_RESPONSE_BYTES),
    );
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.with_context(|| format!("Failed to read {engine} response"))?;
        let received = body.len().saturating_add(chunk.len());
        if received > MAX_SEARCH_RESPONSE_BYTES {
            anyhow::bail!("{engine} response exceeded the 2 MiB limit (at least {received} bytes)");
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

async fn read_search_text(response: reqwest::Response, engine: &str) -> Result<String> {
    let body = read_search_response(response, engine).await?;
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// Web search using configured JSON APIs with keyless HTML fallbacks.
pub struct WebSearchTool {
    client: reqwest::Client,
}

impl WebSearchTool {
    pub fn new() -> Self {
        Self {
            client: crate::provider::shared_http_client(),
        }
    }
}

/// Engine names accepted for `engine`, resolved leniently.
///
/// This used to be `Option<WebSearchEngine>`, so a model that sent
/// `"google"` or `"ddg"` got a hard serde failure naming one field at a time.
/// Every engine name the tool actually supports is listed here, and anything
/// else falls through to the configured default rather than failing the search.
fn parse_engine(value: &str) -> Option<WebSearchEngine> {
    WebSearchEngine::parse(value)
}

/// Exfiltration guard for the one tool whose input leaves for a
/// third-party provider by design. A query is a search phrase, never
/// a payload: refuse (do not redact-and-send — fragments and length
/// still leak, and the error must not echo the secret back) when it
/// carries a recognisable credential or a long opaque blob of the
/// shape an encoded chunk takes. This bounds the channel; it cannot
/// close low-rate chunked exfiltration under the thresholds, which
/// is why the total query length is also capped.
fn validate_search_query(query: &str) -> Result<()> {
    let refuse = || {
        anyhow::anyhow!(
            "Web search query refused: it appears to contain a credential or encoded              payload. Search queries leave this machine for a third-party provider;              rephrase without secret material."
        )
    };
    if crate::message::redact_secrets(query) != query {
        return Err(refuse());
    }
    for token in query.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '"' | '\'' | '<' | '>' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';'
            )
    }) {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        // JWT: three base64url segments, header segment starts eyJ.
        let segments: Vec<&str> = token.split('.').collect();
        if segments.len() == 3
            && segments[0].starts_with("eyJ")
            && segments.iter().all(|s| s.len() >= 10)
        {
            return Err(refuse());
        }
        // Cloud access-key ids.
        if (token.starts_with("AKIA") || token.starts_with("ASIA"))
            && token.len() == 20
            && token
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        {
            return Err(refuse());
        }
        // URL with embedded credentials: scheme://user:pass@host
        if let Some((_, rest)) = token.split_once("://")
            && let Some((authority, _)) = rest.split_once('@')
            && authority.contains(':')
        {
            return Err(refuse());
        }
        // Long opaque blob (encoded chunk). Hash lookups (<=64 hex)
        // stay allowed; a >=128-char base64/hex token is a payload,
        // not a search term.
        if token.len() >= 128
            && token
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '-' | '_'))
            && token.chars().any(|c| c.is_ascii_digit())
            && token.chars().any(|c| c.is_ascii_alphabetic())
        {
            return Err(refuse());
        }
    }
    Ok(())
}

struct WebSearchInput {
    query: String,
    num_results: Option<usize>,
    engine: Option<WebSearchEngine>,
    bing_market: Option<String>,
}

/// Recency window for `recency`. Each engine spells it differently; the
/// mapping lives here so call sites stay engine-agnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Recency {
    Day,
    Week,
    Month,
    Year,
}

impl Recency {
    fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "day" | "d" | "24h" | "today" => Some(Self::Day),
            "week" | "w" | "7d" => Some(Self::Week),
            "month" | "m" | "30d" => Some(Self::Month),
            "year" | "y" | "365d" => Some(Self::Year),
            _ => None,
        }
    }

    /// DuckDuckGo `df` form value.
    fn ddg_df(self) -> &'static str {
        match self {
            Self::Day => "d",
            Self::Week => "w",
            Self::Month => "m",
            Self::Year => "y",
        }
    }

    /// SearXNG `time_range` value.
    fn searxng_time_range(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
            Self::Year => "year",
        }
    }

    /// Bing web `qft` age filter (minutes).
    fn bing_qft(self) -> &'static str {
        match self {
            Self::Day => "+filterui:age-lt1440",
            Self::Week => "+filterui:age-lt10080",
            Self::Month => "+filterui:age-lt43200",
            Self::Year => "+filterui:age-lt525600",
        }
    }

    /// Bing API `freshness` value; the API has no year window, so `Year`
    /// sends no freshness parameter rather than silently narrowing to a
    /// month.
    fn bing_api_freshness(self) -> Option<&'static str> {
        match self {
            Self::Day => Some("Day"),
            Self::Week => Some("Week"),
            Self::Month => Some("Month"),
            Self::Year => None,
        }
    }
}

/// Domain/recency filters for one search. Domains are normalized hostnames
/// (see [`normalize_domain`]); a result matches a domain when its host is
/// that domain or a subdomain of it.
#[derive(Clone, Debug, Default)]
struct SearchFilters {
    allowed_domains: Vec<String>,
    blocked_domains: Vec<String>,
    recency: Option<Recency>,
}

impl SearchFilters {
    fn has_domain_filters(&self) -> bool {
        !self.allowed_domains.is_empty() || !self.blocked_domains.is_empty()
    }

    /// Query actually sent to the engine: `site:`/`-site:` operators are a
    /// hint engines mostly honour, and [`Self::retain`] enforces the same
    /// rule on whatever comes back.
    fn effective_query(&self, query: &str) -> String {
        let mut effective = query.to_string();
        match self.allowed_domains.len() {
            0 => {}
            1 => effective.push_str(&format!(" site:{}", self.allowed_domains[0])),
            _ => {
                let sites: Vec<String> = self
                    .allowed_domains
                    .iter()
                    .map(|domain| format!("site:{domain}"))
                    .collect();
                effective.push_str(&format!(" ({})", sites.join(" OR ")));
            }
        }
        for domain in &self.blocked_domains {
            effective.push_str(&format!(" -site:{domain}"));
        }
        effective
    }

    fn retain(&self, results: Vec<SearchResult>, limit: usize) -> Vec<SearchResult> {
        if !self.has_domain_filters() {
            return results.into_iter().take(limit).collect();
        }
        results
            .into_iter()
            .filter(|result| {
                let Some(host) = reqwest::Url::parse(&result.url)
                    .ok()
                    .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
                else {
                    return false;
                };
                (self.allowed_domains.is_empty()
                    || self
                        .allowed_domains
                        .iter()
                        .any(|domain| host_matches_domain(&host, domain)))
                    && !self
                        .blocked_domains
                        .iter()
                        .any(|domain| host_matches_domain(&host, domain))
            })
            .take(limit)
            .collect()
    }

    fn describe(&self) -> String {
        let mut parts = Vec::new();
        if !self.allowed_domains.is_empty() {
            parts.push(format!("only {}", self.allowed_domains.join(", ")));
        }
        if !self.blocked_domains.is_empty() {
            parts.push(format!("excluding {}", self.blocked_domains.join(", ")));
        }
        if let Some(recency) = self.recency {
            parts.push(format!("past {}", recency.searxng_time_range()));
        }
        parts.join("; ")
    }
}

fn host_matches_domain(host: &str, domain: &str) -> bool {
    host == domain
        || host
            .strip_suffix(domain)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

/// Normalize a user/model-supplied domain filter to a bare hostname.
/// Accepts `example.com`, `*.example.com`, and full URLs; rejects anything
/// that is not a plausible public hostname so a filter can never smuggle
/// query syntax into the effective query.
fn normalize_domain(raw: &str) -> Result<String> {
    let mut value = raw.trim().to_ascii_lowercase();
    if let Some((_, rest)) = value.split_once("://") {
        value = rest.to_string();
    }
    value = value
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .trim_start_matches("*.")
        .trim_end_matches('.')
        .to_string();
    if let Some((host, _port)) = value.rsplit_once(':') {
        value = host.to_string();
    }
    let labels: Vec<&str> = value.split('.').collect();
    let valid = value.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
        && labels
            .last()
            .is_some_and(|tld| tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()));
    anyhow::ensure!(
        valid,
        "Invalid domain filter '{raw}': expected a hostname such as example.com."
    );
    Ok(value)
}

const MAX_DOMAIN_FILTERS: usize = 10;

/// Parse `allowed_domains`/`blocked_domains`: an array of strings, or one
/// comma-separated string (models send both shapes).
fn parse_domain_list(input: &Value, field: &str) -> Result<Vec<String>> {
    let raw: Vec<String> = match input.get(field) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(text)) => text
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| anyhow::anyhow!("{field} entries must be domain strings."))
            })
            .collect::<Result<Vec<_>>>()?,
        Some(_) => anyhow::bail!("{field} must be an array of domain strings."),
    };
    anyhow::ensure!(
        raw.len() <= MAX_DOMAIN_FILTERS,
        "{field} accepts at most {MAX_DOMAIN_FILTERS} domains."
    );
    let mut domains = Vec::new();
    for entry in &raw {
        let domain = normalize_domain(entry)?;
        if !domains.contains(&domain) {
            domains.push(domain);
        }
    }
    Ok(domains)
}

fn parse_search_filters(input: &Value) -> Result<SearchFilters> {
    let allowed_domains = parse_domain_list(input, "allowed_domains")?;
    let blocked_domains = parse_domain_list(input, "blocked_domains")?;
    if let Some(conflict) = allowed_domains
        .iter()
        .find(|domain| blocked_domains.contains(domain))
    {
        anyhow::bail!("Domain '{conflict}' is in both allowed_domains and blocked_domains.");
    }
    let recency = match input.get("recency") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.trim().is_empty() => None,
        Some(Value::String(text)) => Some(Recency::parse(text).ok_or_else(|| {
            anyhow::anyhow!("Invalid recency '{text}': expected day, week, month, or year.")
        })?),
        Some(_) => anyhow::bail!("recency must be one of: day, week, month, year."),
    };
    Ok(SearchFilters {
        allowed_domains,
        blocked_domains,
        recency,
    })
}

#[derive(Debug)]
struct SearchResult {
    title: String,
    url: String,
    snippet: String,
}

#[derive(Clone, Copy)]
struct BingSearchOptions<'a> {
    market: &'a str,
    configured_api_key: Option<&'a str>,
    api_key_env: &'a str,
}

#[async_trait]
impl Tool for WebSearchTool {
    fn name(&self) -> &str {
        "websearch"
    }

    fn description(&self) -> &str {
        "Search the web for current information. Returns results with titles, URLs, and snippets. Use webfetch after to read specific pages. Supports bing_rss, duckduckgo, bing, searxng. Bing RSS needs no API key or account; configured SearXNG is preferred automatically. Narrow with allowed_domains/blocked_domains and recency (day/week/month/year) when the source or freshness matters."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["query"],
            "properties": {
                "intent": super::intent_schema_property(),
                "query": {
                    "type": "string",
                    "maxLength": MAX_SEARCH_QUERY_CHARS,
                    "description": "Search query (maximum 2,000 characters)."
                },
                "num_results": {
                    "type": "integer",
                    "description": "Max results."
                },
                "engine": {
                    "type": "string",
                    "enum": ["bing_rss", "duckduckgo", "bing", "searxng"],
                    "description": "Engine. Defaults to keyless Bing RSS. SearXNG uses ALPHACODE_SEARXNG_URL and needs no API key."
                },
                "allowed_domains": {
                    "type": "array",
                    "items": {"type": "string"},
                    "maxItems": MAX_DOMAIN_FILTERS,
                    "description": "Only return results from these domains (subdomains included), e.g. [\"docs.rs\", \"rust-lang.org\"]."
                },
                "blocked_domains": {
                    "type": "array",
                    "items": {"type": "string"},
                    "maxItems": MAX_DOMAIN_FILTERS,
                    "description": "Exclude results from these domains (subdomains included)."
                },
                "recency": {
                    "type": "string",
                    "enum": ["day", "week", "month", "year"],
                    "description": "Only return results published within this window, where the engine supports it."
                },
                "bing_market": {
                    "type": "string",
                    "maxLength": MAX_BING_MARKET_CHARS,
                    "description": "Optional Bing market, e.g. en-US or zh-CN. Defaults to ALPHACODE_BING_MARKET or en-US."
                }
            }
        })
    }

    fn execution_class(&self, _input: &Value) -> super::ToolExecutionClass {
        super::ToolExecutionClass::ReadOnly
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        // `query` is recovered rather than deserialized, because the models that
        // mistype it here send it under a different key entirely, and search is
        // the tool they reach for when they are stuck — a failed query costs the
        // most expensive kind of turn.
        let query = super::coerce_text_arg(
            &input,
            "websearch",
            "query",
            &["q", "search", "term", "text", "keywords"],
        )?;
        anyhow::ensure!(
            query.chars().take(MAX_SEARCH_QUERY_CHARS + 1).count() <= MAX_SEARCH_QUERY_CHARS,
            "Web search query is limited to {MAX_SEARCH_QUERY_CHARS} characters."
        );
        validate_search_query(&query)?;
        if let Some(market) = input.get("bing_market").and_then(Value::as_str) {
            anyhow::ensure!(
                market.chars().take(MAX_BING_MARKET_CHARS + 1).count() <= MAX_BING_MARKET_CHARS,
                "bing_market is limited to {MAX_BING_MARKET_CHARS} characters."
            );
            // The market value is sent to the search provider too; it
            // is a locale tag, never a free-text channel.
            anyhow::ensure!(
                market
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
                "bing_market must be a locale tag such as en-US."
            );
        }
        let params = WebSearchInput {
            query,
            num_results: input.get("num_results").and_then(|value| {
                value
                    .as_u64()
                    .and_then(|number| usize::try_from(number).ok())
                    .or_else(|| {
                        value
                            .as_str()
                            .and_then(|text| text.trim().parse::<usize>().ok())
                    })
            }),
            engine: input
                .get("engine")
                .and_then(Value::as_str)
                .and_then(parse_engine),
            bing_market: input
                .get("bing_market")
                .and_then(Value::as_str)
                .map(str::to_string),
        };
        let filters = parse_search_filters(&input)?;
        let num_results = params.num_results.unwrap_or(8).clamp(1, 20);
        // Domain filtering happens after the engine replies, so ask for a
        // full page to filter down from instead of starving the result set.
        let fetch_results = if filters.has_domain_filters() {
            20
        } else {
            num_results
        };
        let effective_query = filters.effective_query(&params.query);

        let config = crate::config::config();
        let mut engines = Vec::new();
        if params.engine.is_none()
            && (config
                .websearch
                .searxng_url
                .as_deref()
                .is_some_and(|url| !url.trim().is_empty())
                || std::env::var(&config.websearch.searxng_url_env)
                    .is_ok_and(|url| !url.trim().is_empty()))
        {
            engines.push(WebSearchEngine::Searxng);
        }
        engines.push(params.engine.unwrap_or(config.websearch.engine));
        engines.extend(config.websearch.fallback_engines.iter().copied());
        let mut seen = std::collections::HashSet::new();
        engines.retain(|engine| seen.insert(*engine));

        let market = params
            .bing_market
            .as_deref()
            .unwrap_or(&config.websearch.bing_market);
        let mut last_error = None;
        let mut results = Vec::new();
        let mut saw_filtered_out = false;
        for (index, engine) in engines.into_iter().enumerate() {
            let allow_bing_api = index == 0;
            match self
                .search_with_engine(
                    engine,
                    &effective_query,
                    fetch_results,
                    BingSearchOptions {
                        market,
                        configured_api_key: config.websearch.bing_api_key.as_deref(),
                        api_key_env: &config.websearch.bing_api_key_env,
                    },
                    allow_bing_api,
                    &filters,
                )
                .await
            {
                Ok(found) => {
                    let raw_empty = found.is_empty();
                    let kept = filters.retain(found, num_results);
                    if !kept.is_empty() {
                        results = kept;
                        break;
                    }
                    // Engine answered but every result fell outside the
                    // domain filters: try the next engine instead of
                    // reporting an empty search.
                    saw_filtered_out |= !raw_empty;
                }
                Err(err) => last_error = Some(err),
            }
        }

        if results.is_empty()
            && let Some(err) = last_error
        {
            anyhow::bail!(
                "Web search unavailable: {err}. Public search engines may be temporarily unavailable. Retry later or set ALPHACODE_SEARXNG_URL to a trusted public SearXNG instance with JSON enabled (no API key required)."
            );
        }

        if results.is_empty() {
            if saw_filtered_out {
                return Ok(ToolOutput::new(format!(
                    "No results found for: {} ({})\n\n\
                     Engines returned results, but none matched the domain filters. \
                     Widen allowed_domains or drop blocked_domains and retry.",
                    params.query,
                    filters.describe()
                )));
            }
            return Ok(ToolOutput::new(format!(
                "No results found for: {}\n\n\
                 If results are consistently empty on this machine, the default \
                 DuckDuckGo/Bing engines may be blocked here by TLS fingerprinting \
                 or IP reputation (common on Linux/servers). Workarounds:\n\
                 - Point at a SearXNG instance: set `websearch.searxng_url` (or \
                 ALPHACODE_SEARXNG_URL) and use engine \"searxng\".\n\
                 - Or try engine \"bing_rss\" for keyless RSS search.",
                params.query
            )));
        }

        let mut output = format!(
            "Search results for: {} ({} results)\n\n",
            params.query,
            results.len()
        );

        for (i, result) in results.iter().enumerate() {
            // Compact format: title, URL, snippet on fewer lines to save tokens.
            // Bold markdown around titles costs 4 extra chars per result; drop it
            // for search output where the model reads structured data, not prose.
            let snippet = truncate_search_snippet(&result.snippet, 200);
            let title = truncate_search_field(&result.title, 300);
            let url = truncate_search_field(&result.url, 500);
            if snippet.is_empty() {
                output.push_str(&format!("{}. {}\n   {}\n\n", i + 1, title, url,));
            } else {
                output.push_str(&format!(
                    "{}. {}\n   {}\n   {}\n\n",
                    i + 1,
                    title,
                    url,
                    snippet,
                ));
            }
        }

        Ok(ToolOutput::new(output))
    }
}

/// Extension trait so call sites can write `builder.send_with_retry(client, label).await?`
/// instead of building an intermediate `Request` and wiring the policy themselves.
/// The retry loop is non-idempotent because the search bodies are read-only
/// queries that tolerate replay.
trait WebSearchSendWithRetry {
    fn send_with_retry<'a>(
        self,
        client: &'a reqwest::Client,
        label: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<reqwest::Response>> + Send + 'a>>;
}

impl WebSearchSendWithRetry for reqwest::RequestBuilder {
    fn send_with_retry<'a>(
        self,
        client: &'a reqwest::Client,
        label: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<reqwest::Response>> + Send + 'a>>
    {
        Box::pin(async move {
            let request = self.timeout(SEARCH_REQUEST_TIMEOUT);
            let mut policy = crate::alphacode_provider_core::retry::RetryPolicy::for_http_tools();
            policy.retry_non_idempotent = true;
            policy.max_attempts = 3;
            crate::alphacode_provider_core::retry::send_builder_with_retry(
                client, request, &policy, label,
            )
            .await
            .context("websearch request failed")
        })
    }
}

impl WebSearchTool {
    async fn search_with_engine(
        &self,
        engine: WebSearchEngine,
        query: &str,
        num_results: usize,
        bing: BingSearchOptions<'_>,
        allow_bing_api: bool,
        filters: &SearchFilters,
    ) -> Result<Vec<SearchResult>> {
        match engine {
            WebSearchEngine::BingRss => {
                self.search_bing_rss(query, num_results, bing.market, filters)
                    .await
            }
            WebSearchEngine::Duckduckgo => {
                self.search_duckduckgo(query, num_results, filters).await
            }
            WebSearchEngine::Bing => {
                self.search_bing(query, num_results, bing, allow_bing_api, filters)
                    .await
            }
            WebSearchEngine::Searxng => self.search_searxng(query, num_results, filters).await,
        }
    }

    async fn search_bing_rss(
        &self,
        query: &str,
        num_results: usize,
        market: &str,
        filters: &SearchFilters,
    ) -> Result<Vec<SearchResult>> {
        let mut request = self.client.get("https://www.bing.com/search").query(&[
            ("q", query),
            ("format", "rss"),
            ("mkt", market),
        ]);
        if let Some(recency) = filters.recency {
            request = request.query(&[("qft", recency.bing_qft())]);
        }
        let response = request.send_with_retry(&self.client, "websearch").await?;
        if !response.status().is_success() {
            anyhow::bail!("Bing RSS returned HTTP {}", response.status());
        }
        let body = read_search_text(response, "Bing RSS").await?;
        parse_bing_rss_results(&body, num_results)
    }

    async fn search_duckduckgo(
        &self,
        query: &str,
        num_results: usize,
        filters: &SearchFilters,
    ) -> Result<Vec<SearchResult>> {
        // DuckDuckGo's HTML endpoint serves an anti-bot "anomaly" challenge
        // (HTTP 200, no results) for automated requests. A CAPTCHA immediately
        // advances to the next engine; only transport/status failures retry.
        const ANTI_BOT_RETRIES: u32 = 2;
        const ANTI_BOT_DELAY_MS: u64 = 1500;

        let mut last_err: Option<anyhow::Error> = None;
        for attempt in 0..=ANTI_BOT_RETRIES {
            if attempt > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(
                    ANTI_BOT_DELAY_MS * attempt as u64,
                ))
                .await;
            }
            let user_agent = crate::alphacode_provider_core::with_alphacode_brand(
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/125.0.0.0 Safari/537.36",
            );
            let response = self
                .client
                .post("https://html.duckduckgo.com/html/")
                .header(reqwest::header::USER_AGENT, user_agent)
                .header(reqwest::header::ACCEPT, "text/html,application/xhtml+xml")
                .header(
                    reqwest::header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                )
                .form(&{
                    let mut form = vec![("q", query), ("kl", "us-en")];
                    if let Some(recency) = filters.recency {
                        form.push(("df", recency.ddg_df()));
                    }
                    form
                })
                .send_with_retry(&self.client, "websearch")
                .await;

            let response = match response {
                Ok(r) => r,
                Err(e) => {
                    last_err = Some(e);
                    continue;
                }
            };

            if !response.status().is_success() {
                last_err = Some(anyhow::anyhow!(
                    "Search failed with status: {}",
                    response.status()
                ));
                continue;
            }

            let body = read_search_text(response, "DuckDuckGo").await?;
            let results = parse_ddg_results(&body, num_results);
            if results.is_empty() {
                if let Some(reason) = detect_anti_bot_page(&body) {
                    anyhow::bail!("DuckDuckGo requires a CAPTCHA ({reason})");
                }
                return Ok(results);
            }
            return Ok(results);
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("DuckDuckGo search failed")))
    }

    async fn search_bing(
        &self,
        query: &str,
        num_results: usize,
        options: BingSearchOptions<'_>,
        allow_api: bool,
        filters: &SearchFilters,
    ) -> Result<Vec<SearchResult>> {
        if allow_api {
            if let Some(api_key) = options
                .configured_api_key
                .filter(|key| !key.trim().is_empty())
            {
                return self
                    .search_bing_api(query, num_results, options.market, filters, api_key)
                    .await;
            }
            if let Ok(api_key) = std::env::var(options.api_key_env)
                && !api_key.trim().is_empty()
            {
                return self
                    .search_bing_api(query, num_results, options.market, filters, &api_key)
                    .await;
            }
        }

        // Also benefit existing configs that still select `bing` after DDG.
        if let Ok(results) = self
            .search_bing_rss(query, num_results, options.market, filters)
            .await
            && !results.is_empty()
        {
            return Ok(results);
        }
        self.search_bing_html(query, num_results, options.market, filters)
            .await
    }

    async fn search_bing_api(
        &self,
        query: &str,
        num_results: usize,
        market: &str,
        filters: &SearchFilters,
        api_key: &str,
    ) -> Result<Vec<SearchResult>> {
        let mut request = self
            .client
            .get("https://api.bing.microsoft.com/v7.0/search")
            .query(&[
                ("q", query),
                ("count", &num_results.to_string()),
                ("mkt", market),
            ]);
        if let Some(freshness) = filters.recency.and_then(Recency::bing_api_freshness) {
            request = request.query(&[("freshness", freshness)]);
        }
        let response = request
            .header("Ocp-Apim-Subscription-Key", api_key)
            .send_with_retry(&self.client, "websearch")
            .await?;

        if !response.status().is_success() {
            return Err(anyhow::anyhow!(
                "Bing API search failed with status: {}",
                response.status()
            ));
        }

        let body = read_search_response(response, "Bing API").await?;
        let parsed = serde_json::from_slice(&body).context("Failed to parse Bing API response")?;
        Ok(parse_bing_api_results(parsed, num_results))
    }

    async fn search_bing_html(
        &self,
        query: &str,
        num_results: usize,
        market: &str,
        filters: &SearchFilters,
    ) -> Result<Vec<SearchResult>> {
        let mut url = format!(
            "https://www.bing.com/search?q={}&mkt={}",
            urlencoding::encode(query),
            urlencoding::encode(market)
        );
        if let Some(recency) = filters.recency {
            url.push_str(&format!("&qft={}", urlencoding::encode(recency.bing_qft())));
        }

        // A desktop platform literal here would not describe this host and is
        // a known false-positive marker in a Windows executable; a neutral
        // crawler token is accurate and carries the same request semantics.
        let user_agent =
            crate::alphacode_provider_core::with_alphacode_brand("Mozilla/5.0 (compatible)");
        let response = self
            .client
            .get(&url)
            .header(reqwest::header::USER_AGENT, user_agent)
            .send_with_retry(&self.client, "websearch")
            .await?;

        if !response.status().is_success() {
            return Err(anyhow::anyhow!(
                "Bing search failed with status: {}",
                response.status()
            ));
        }

        let body = read_search_text(response, "Bing").await?;
        let results = parse_bing_html_results(&body, num_results);
        if results.is_empty()
            && let Some(reason) = detect_anti_bot_page(&body)
        {
            return Err(anyhow::anyhow!(
                "Bing served an anti-bot challenge page ({reason}) instead of results."
            ));
        }

        Ok(results)
    }

    /// Query a user-configured SearXNG instance via its JSON API. SearXNG is a
    /// self-hostable metasearch engine; because the request goes to an instance
    /// the user controls (or a public one they trust), it sidesteps the TLS
    /// fingerprinting / IP-reputation blocks that DuckDuckGo and Bing apply to
    /// scraped requests on some hosts (see issue #270).
    async fn search_searxng(
        &self,
        query: &str,
        num_results: usize,
        filters: &SearchFilters,
    ) -> Result<Vec<SearchResult>> {
        let config = crate::config::config();
        let base = config
            .websearch
            .searxng_url
            .as_deref()
            .filter(|u| !u.trim().is_empty())
            .map(|u| u.to_string())
            .or_else(|| {
                std::env::var(&config.websearch.searxng_url_env)
                    .ok()
                    .filter(|u| !u.trim().is_empty())
            })
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "SearXNG engine selected but no instance URL configured. Set \
                     `websearch.searxng_url` in your config or the {} environment \
                     variable to a SearXNG base URL (e.g. https://searx.example.org).",
                    config.websearch.searxng_url_env
                )
            })?;

        let endpoint = format!("{}/search", base.trim_end_matches('/'));
        // Neutral crawler token, not a desktop platform literal: a Windows
        // build carrying X11/macOS client identities is a known
        // false-positive marker (see scripts/verify-no-av-triggers.py).
        let user_agent =
            crate::alphacode_provider_core::with_alphacode_brand("Mozilla/5.0 (compatible)");
        let mut request = self
            .client
            .get(&endpoint)
            .query(&[("q", query), ("format", "json")]);
        if let Some(recency) = filters.recency {
            request = request.query(&[("time_range", recency.searxng_time_range())]);
        }
        let response = request
            .header(reqwest::header::USER_AGENT, user_agent)
            .header(reqwest::header::ACCEPT, "application/json")
            .send_with_retry(&self.client, "websearch")
            .await?;

        if !response.status().is_success() {
            return Err(anyhow::anyhow!(
                "SearXNG search failed with status {} (endpoint: {endpoint}). \
                 Ensure the instance has the JSON format enabled in its settings.",
                response.status()
            ));
        }

        let body = read_search_response(response, "SearXNG").await?;
        let parsed: SearxngResponse = serde_json::from_slice(&body).map_err(|err| {
            anyhow::anyhow!(
                "SearXNG returned a non-JSON response ({err}). The instance may have \
                 the JSON format disabled; enable `formats: [html, json]` in its settings."
            )
        })?;

        Ok(parse_searxng_results(parsed, num_results))
    }
}

/// Map a parsed SearXNG JSON response to `SearchResult`s, dropping entries with
/// empty URLs and capping to `num_results`.
fn parse_searxng_results(response: SearxngResponse, num_results: usize) -> Vec<SearchResult> {
    response
        .results
        .into_iter()
        .filter_map(|r| {
            let url = valid_search_url(&r.url)?;
            Some(SearchResult {
                title: if r.title.trim().is_empty() {
                    url.clone()
                } else {
                    r.title
                },
                url,
                snippet: r.content.unwrap_or_default(),
            })
        })
        .take(num_results)
        .collect()
}

fn valid_search_url(value: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(value.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    Some(parsed.to_string())
}

mod search_regex {
    use regex::Regex;
    use std::sync::OnceLock;

    fn compile_regex(pattern: &str, label: &str) -> Option<Regex> {
        match Regex::new(pattern) {
            Ok(regex) => Some(regex),
            Err(err) => {
                crate::logging::warn(&format!(
                    "websearch: failed to compile static regex {label}: {}",
                    err
                ));
                None
            }
        }
    }

    macro_rules! static_regex {
        ($name:ident, $pat:expr_2021) => {
            pub fn $name() -> Option<&'static Regex> {
                static RE: OnceLock<Option<Regex>> = OnceLock::new();
                RE.get_or_init(|| compile_regex($pat, stringify!($name)))
                    .as_ref()
            }
        };
    }

    static_regex!(
        result_link,
        r#"(?s)<a[^>]*class="result__a"[^>]*href="([^"]*)"[^>]*>(.*?)</a>"#
    );
    static_regex!(
        result_snippet,
        r#"(?s)<a[^>]*class="result__snippet"[^>]*>(.*?)</a>"#
    );
    static_regex!(tag, r"<[^>]+>");
    static_regex!(
        bing_result_block,
        r#"(?s)<li[^>]*class="[^"]*\bb_algo\b[^"]*"[^>]*>(.*?)</li>"#
    );
    static_regex!(
        bing_link,
        r#"(?s)<h2[^>]*>\s*<a[^>]*href="([^"]+)"[^>]*>(.*?)</a>\s*</h2>"#
    );
    static_regex!(
        bing_caption,
        r#"(?s)<div[^>]*class="[^"]*\bb_caption\b[^"]*"[^>]*>.*?<p[^>]*>(.*?)</p>"#
    );
}

#[derive(Deserialize)]
struct SearxngResponse {
    #[serde(default)]
    results: Vec<SearxngResult>,
}

#[derive(Deserialize)]
struct SearxngResult {
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    content: Option<String>,
}

#[derive(Deserialize)]
struct BingApiResponse {
    #[serde(rename = "webPages")]
    web_pages: Option<BingWebPages>,
}

#[derive(Deserialize)]
struct BingWebPages {
    value: Vec<BingWebPage>,
}

#[derive(Deserialize)]
struct BingWebPage {
    name: String,
    url: String,
    #[serde(default)]
    snippet: String,
}

fn parse_bing_rss_results(body: &str, max_results: usize) -> Result<Vec<SearchResult>> {
    if let Some(reason) = detect_anti_bot_page(body) {
        anyhow::bail!("Bing RSS requires a CAPTCHA ({reason})");
    }
    let document = roxmltree::Document::parse(body).context("Bing RSS returned invalid XML")?;
    let root = document.root_element();
    if !root.has_tag_name("rss") {
        anyhow::bail!("Bing RSS returned a page instead of a search feed");
    }
    let channel = root
        .children()
        .find(|node| node.has_tag_name("channel"))
        .context("Bing RSS feed is missing its channel")?;
    Ok(channel
        .children()
        .filter(|node| node.has_tag_name("item"))
        .filter_map(|item| {
            let field = |tag| {
                item.children()
                    .find(|node| node.has_tag_name(tag))
                    .and_then(|node| node.text())
                    .unwrap_or_default()
                    .trim()
            };
            let url = valid_search_url(field("link"))?;
            let title = field("title");
            Some(SearchResult {
                title: if title.is_empty() {
                    url.as_str()
                } else {
                    title
                }
                .to_string(),
                url,
                snippet: field("description").to_string(),
            })
        })
        .take(max_results)
        .collect())
}

#[test]
fn bing_rss_handles_entities_cdata_and_rejects_non_feeds() {
    assert_eq!(
        serde_json::to_value(WebSearchEngine::default()).unwrap(),
        "bing_rss"
    );
    assert_eq!(
        serde_json::from_str::<WebSearchEngine>(r#""bing_rss""#).unwrap(),
        WebSearchEngine::BingRss
    );
    let feed = r#"<?xml version="1.0"?><rss version="2.0"><channel>
        <item><title>Unsafe</title><link>javascript:alert(1)</link></item>
        <item><title>A &amp; B</title><link>https://example.org/?a=1&amp;b=2</link><description><![CDATA[Search <details>]]></description></item>
        <item><link>https://example.net/</link></item>
        </channel></rss>"#;
    let results = parse_bing_rss_results(feed, 1).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].title, "A & B");
    assert_eq!(results[0].url, "https://example.org/?a=1&b=2");
    assert_eq!(results[0].snippet, "Search <details>");
    assert!(parse_bing_rss_results("<html><body>no feed</body></html>", 8).is_err());
    assert!(
        parse_bing_rss_results("<rss><channel/></rss>", 8)
            .unwrap()
            .is_empty()
    );
    assert!(parse_bing_rss_results("<rss><channel>", 8).is_err());
}

fn parse_bing_api_results(response: BingApiResponse, max_results: usize) -> Vec<SearchResult> {
    response
        .web_pages
        .map(|pages| {
            pages
                .value
                .into_iter()
                .filter_map(|page| {
                    Some(SearchResult {
                        title: page.name,
                        url: valid_search_url(&page.url)?,
                        snippet: page.snippet,
                    })
                })
                .take(max_results)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_bing_html_results(html: &str, max_results: usize) -> Vec<SearchResult> {
    let mut results = Vec::new();
    let (Some(block_re), Some(link_re), Some(caption_re), Some(tag_re)) = (
        search_regex::bing_result_block(),
        search_regex::bing_link(),
        search_regex::bing_caption(),
        search_regex::tag(),
    ) else {
        return results;
    };

    for block in block_re.captures_iter(html) {
        if results.len() >= max_results {
            break;
        }
        let Some(link) = link_re.captures(&block[1]) else {
            continue;
        };
        let raw_url = html_decode(&link[1]);
        let Some(url) = valid_search_url(&raw_url) else {
            continue;
        };
        if url.contains("bing.com") {
            continue;
        }
        let title = html_decode(&tag_re.replace_all(&link[2], ""));
        let snippet = caption_re
            .captures(&block[1])
            .map(|cap| html_decode(&tag_re.replace_all(&cap[1], "")))
            .unwrap_or_default();
        results.push(SearchResult {
            title,
            url,
            snippet,
        });
    }

    results
}

fn parse_ddg_results(html: &str, max_results: usize) -> Vec<SearchResult> {
    let mut results = Vec::new();

    let (Some(result_link), Some(result_snippet), Some(tag)) = (
        search_regex::result_link(),
        search_regex::result_snippet(),
        search_regex::tag(),
    ) else {
        return results;
    };

    let links: Vec<_> = result_link.captures_iter(html).collect();
    let snippets: Vec<_> = result_snippet.captures_iter(html).collect();

    for (i, link_cap) in links.iter().enumerate() {
        if results.len() >= max_results {
            break;
        }

        let raw_url = decode_ddg_url(&link_cap[1]);
        let Some(url) = valid_search_url(&raw_url) else {
            continue;
        };
        let title = html_decode(&tag.replace_all(&link_cap[2], ""));

        if url.contains("duckduckgo.com") {
            continue;
        }

        let snippet = if i < snippets.len() {
            let raw = &snippets[i][1];
            html_decode(&tag.replace_all(raw, ""))
        } else {
            String::new()
        };

        results.push(SearchResult {
            title,
            url,
            snippet,
        });
    }

    results
}

/// Detect whether an HTML body is an anti-bot/captcha challenge rather than a
/// real results page. DuckDuckGo (and similar) serve these with HTTP 200, so a
/// successful status plus zero parsed results is ambiguous without this check.
///
/// Returns a short human-readable reason when a challenge page is detected.
fn detect_anti_bot_page(html: &str) -> Option<&'static str> {
    let lowered = html.to_ascii_lowercase();
    const MARKERS: &[(&str, &str)] = &[
        ("anomaly-modal", "anomaly challenge"),
        ("anomaly.js", "anomaly challenge"),
        ("dpn=1", "anomaly challenge"),
        ("captcha", "captcha"),
        ("g-recaptcha", "recaptcha"),
        ("are you a robot", "bot check"),
        ("unusual traffic", "bot check"),
        ("verify you are human", "human verification"),
        ("challenge-platform", "cloudflare challenge"),
        ("cf-challenge", "cloudflare challenge"),
    ];
    for (needle, reason) in MARKERS {
        if lowered.contains(needle) {
            return Some(reason);
        }
    }
    None
}

fn decode_ddg_url(url: &str) -> String {
    // DDG wraps URLs like //duckduckgo.com/l/?uddg=ACTUAL_URL&...
    if let Some(uddg_start) = url.find("uddg=") {
        let start = uddg_start + 5;
        let end = url[start..]
            .find('&')
            .map(|i| start + i)
            .unwrap_or(url.len());
        let encoded = &url[start..end];
        urlencoding::decode(encoded)
            .map(|s| s.to_string())
            .unwrap_or_else(|_| encoded.to_string())
    } else {
        url.to_string()
    }
}

fn html_decode(s: &str) -> String {
    s.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&apos;", "'")
        .trim()
        .to_string()
}

/// Truncate a search snippet to a maximum character count, cutting at a word
/// boundary and appending an ellipsis when truncated. Long snippets rarely
/// carry more signal beyond the first sentence.
fn truncate_search_snippet(snippet: &str, max_chars: usize) -> String {
    if snippet.chars().count() <= max_chars {
        return snippet.to_string();
    }
    if max_chars == 0 {
        return String::new();
    }
    let prefix_len = max_chars - 1; // Reserve one character for the ellipsis.
    let cut = snippet
        .char_indices()
        .nth(prefix_len)
        .map_or(snippet.len(), |(index, _)| index);
    let prefix = &snippet[..cut];
    // Prefer cutting at the last sentence-ending punctuation within budget.
    if let Some(end) = prefix.rfind(['.', '!', '?'])
        && prefix[..=end].chars().count() > prefix_len / 2
    {
        return format!("{}…", &prefix[..=end]);
    }
    // Fall back to word boundary.
    if let Some(space) = prefix.rfind(' ')
        && prefix[..space].chars().count() > prefix_len / 2
    {
        return format!("{}…", &prefix[..space]);
    }
    format!("{prefix}…")
}

/// Truncate a field without preferring prose boundaries; URLs must be cut at
/// a valid UTF-8 character boundary and clearly marked when incomplete.
fn truncate_search_field(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    if max_chars == 0 {
        return String::new();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let prefix: String = value.chars().take(max_chars - 1).collect();
    format!("{prefix}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bing_html_results() {
        let html = r#"
            <li class="b_algo">
              <h2><a href="https://example.com/rust">Rust &amp; Cargo</a></h2>
              <div class="b_caption"><p>A <strong>systems</strong> language.</p></div>
            </li>
            <li class="b_algo"><h2><a href="https://www.bing.com/aclk">ad</a></h2></li>
            <li class="b_algo">
              <h2><a href="https://example.org/alphacode">Alphacode</a></h2>
              <div class="b_caption"><p>Agentic coding.</p></div>
            </li>
        "#;

        let results = parse_bing_html_results(html, 10);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title, "Rust & Cargo");
        assert_eq!(results[0].url, "https://example.com/rust");
        assert_eq!(results[0].snippet, "A systems language.");
        assert_eq!(results[1].title, "Alphacode");
    }

    #[test]
    fn parses_bing_api_results() {
        let response: BingApiResponse = serde_json::from_value(json!({
            "webPages": {
                "value": [
                    {"name": "One", "url": "https://one.test", "snippet": "first"},
                    {"name": "Two", "url": "https://two.test", "snippet": "second"}
                ]
            }
        }))
        .unwrap();

        let results = parse_bing_api_results(response, 1);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "One");
        assert_eq!(results[0].url, "https://one.test/");
    }

    #[test]
    fn parses_ddg_html_results() {
        // Mirrors the markup html.duckduckgo.com returns for the POST form,
        // where titles and snippets contain inline <b> highlight tags.
        let html = r#"
            <div class="result results_links results_links_deep web-result">
              <a class="result__a" href="https://rust-lang.org/"><b>Rust</b> Language</a>
              <a class="result__snippet" href="https://rust-lang.org/">A <b>systems</b> programming language.</a>
            </div>
            <div class="result results_links results_links_deep web-result">
              <a class="result__a" href="https://en.wikipedia.org/wiki/Rust">Rust on Wikipedia</a>
              <a class="result__snippet" href="https://en.wikipedia.org/wiki/Rust">Encyclopedia <b>entry</b>.</a>
            </div>
        "#;

        let results = parse_ddg_results(html, 10);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title, "Rust Language");
        assert_eq!(results[0].url, "https://rust-lang.org/");
        assert_eq!(results[0].snippet, "A systems programming language.");
        assert_eq!(results[1].url, "https://en.wikipedia.org/wiki/Rust");
        assert_eq!(results[1].snippet, "Encyclopedia entry.");
    }

    #[test]
    fn websearch_engine_accepts_aliases() {
        assert_eq!(
            WebSearchEngine::parse("ddg"),
            Some(WebSearchEngine::Duckduckgo)
        );
        assert_eq!(WebSearchEngine::parse("bing"), Some(WebSearchEngine::Bing));
        assert_eq!(WebSearchEngine::parse("google"), None);
    }

    #[test]
    fn detects_ddg_anomaly_challenge_page() {
        // Shape of the anti-bot challenge DDG serves (HTTP 200) instead of
        // results when a request is flagged (e.g. TLS fingerprint on Linux).
        let html = r#"<!DOCTYPE html><html><head>
            <script src="/dist/anomaly.js"></script></head>
            <body><div class="anomaly-modal__title">Unfortunately, bots use DuckDuckGo too.</div>
            </body></html>"#;
        assert_eq!(detect_anti_bot_page(html), Some("anomaly challenge"));
        // And it should parse to zero real results.
        assert!(parse_ddg_results(html, 10).is_empty());
    }

    #[test]
    fn detects_generic_captcha_page() {
        let html = r#"<html><body><div class="g-recaptcha"></div>
            Please verify you are human.</body></html>"#;
        assert!(detect_anti_bot_page(html).is_some());
    }

    #[test]
    fn real_results_are_not_flagged_as_anti_bot() {
        let html = r#"
            <div class="result results_links web-result">
              <a class="result__a" href="https://rust-lang.org/">Rust</a>
              <a class="result__snippet" href="https://rust-lang.org/">A language.</a>
            </div>
        "#;
        assert_eq!(detect_anti_bot_page(html), None);
        assert_eq!(parse_ddg_results(html, 10).len(), 1);
    }

    // Captured from a live DuckDuckGo request that was flagged on Linux (GH #270):
    // the HTML endpoint returns HTTP 202 with an "anomaly" challenge page and no
    // results. These fixtures pin the real-world shapes so the fix stays honest.
    #[test]
    fn real_captured_ddg_anomaly_fixture_is_detected() {
        let html = include_str!("testdata/ddg_anomaly.html");
        // The bug: this page parses to zero real results...
        assert!(
            parse_ddg_results(html, 10).is_empty(),
            "anomaly page should yield no results"
        );
        // ...but the fix now recognizes it as a challenge instead of a silent
        // "no results found".
        assert_eq!(detect_anti_bot_page(html), Some("anomaly challenge"));
    }

    #[test]
    fn real_captured_ddg_results_fixture_parses() {
        let html = include_str!("testdata/ddg_results.html");
        assert_eq!(detect_anti_bot_page(html), None);
        assert!(
            !parse_ddg_results(html, 10).is_empty(),
            "real results page should yield results"
        );
    }

    #[test]
    fn parses_searxng_json_results() {
        // Shape of a real SearXNG /search?format=json response (#270).
        let body = serde_json::json!({
            "query": "rust",
            "results": [
                {
                    "url": "https://www.rust-lang.org/",
                    "title": "Rust Programming Language",
                    "content": "A language empowering everyone."
                },
                {
                    "url": "https://doc.rust-lang.org/book/",
                    "title": "The Rust Book",
                    "content": "Learn Rust."
                },
                // Entry with empty url is dropped; missing content tolerated.
                { "url": "", "title": "junk" },
                { "url": "https://crates.io", "title": "" }
            ]
        });
        let parsed: SearxngResponse = serde_json::from_value(body).unwrap();
        let results = parse_searxng_results(parsed, 10);
        assert_eq!(results.len(), 3, "empty-url entry should be dropped");
        assert_eq!(results[0].url, "https://www.rust-lang.org/");
        assert_eq!(results[0].title, "Rust Programming Language");
        assert_eq!(results[0].snippet, "A language empowering everyone.");
        // Missing title falls back to the URL.
        assert_eq!(results[2].title, "https://crates.io/");
        assert_eq!(results[2].snippet, "");
    }

    #[test]
    fn searxng_results_respect_limit() {
        let body = serde_json::json!({
            "results": (0..10)
                .map(|i| serde_json::json!({"url": format!("https://x/{i}"), "title": "t"}))
                .collect::<Vec<_>>()
        });
        let parsed: SearxngResponse = serde_json::from_value(body).unwrap();
        assert_eq!(parse_searxng_results(parsed, 3).len(), 3);
    }

    #[test]
    fn search_query_refuses_secrets_and_payloads() {
        for bad in [
            "what is sk-ant-oat01-abcdefghijklmnopqrstuvwxyz0123456789",
            "API_KEY=supersecretvalue123 rotation",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.signaturepart123",
            "AKIAIOSFODNN7EXAMPLE leaked",
            "https://user:hunter2pass@example.com/path",
            "Authorization: Bearer abcdef0123456789abcdef0123456789",
        ] {
            assert!(validate_search_query(bad).is_err(), "must refuse: {bad}");
        }
        let blob = "a1".repeat(80);
        assert!(validate_search_query(&format!("decode {blob}")).is_err());
        for good in [
            "rust async trait object safety",
            "api key rotation best practices",
            "sha256 e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855 lookup",
            "CVE-2024-3094 xz backdoor timeline",
        ] {
            assert!(validate_search_query(good).is_ok(), "must allow: {good}");
        }
        // The refusal never echoes the query.
        let err = validate_search_query("AKIAIOSFODNN7EXAMPLE")
            .unwrap_err()
            .to_string();
        assert!(!err.contains("AKIA"), "{err}");
    }

    #[test]
    fn domain_filters_normalize_and_reject_query_syntax() {
        assert_eq!(normalize_domain("Docs.RS").unwrap(), "docs.rs");
        assert_eq!(normalize_domain("*.example.com").unwrap(), "example.com");
        assert_eq!(
            normalize_domain("https://www.example.com:8443/path?q=1").unwrap(),
            "www.example.com"
        );
        for bad in [
            "",
            "localhost",
            "exa mple.com",
            "site:example.com",
            "-example.com",
            "example.c",
            "example.com OR site:evil.com",
        ] {
            assert!(normalize_domain(bad).is_err(), "must reject: {bad}");
        }
    }

    #[test]
    fn search_filters_parse_both_shapes_and_conflicts() {
        let filters = parse_search_filters(&json!({
            "allowed_domains": ["docs.rs", "https://rust-lang.org/learn"],
            "blocked_domains": "spam.example, ads.example",
            "recency": "week"
        }))
        .unwrap();
        assert_eq!(filters.allowed_domains, ["docs.rs", "rust-lang.org"]);
        assert_eq!(filters.blocked_domains, ["spam.example", "ads.example"]);
        assert_eq!(filters.recency, Some(Recency::Week));
        assert_eq!(
            filters.effective_query("async traits"),
            "async traits (site:docs.rs OR site:rust-lang.org) -site:spam.example -site:ads.example"
        );
        assert!(
            parse_search_filters(&json!({
                "allowed_domains": ["example.com"],
                "blocked_domains": ["example.com"]
            }))
            .is_err()
        );
        assert!(parse_search_filters(&json!({"recency": "hour"})).is_err());
        assert!(parse_search_filters(&json!({"allowed_domains": [42]})).is_err());
    }

    #[test]
    fn domain_filters_retain_subdomains_and_drop_blocked() {
        let result = |url: &str| SearchResult {
            title: url.to_string(),
            url: url.to_string(),
            snippet: String::new(),
        };
        let filters = SearchFilters {
            allowed_domains: vec!["example.com".to_string()],
            blocked_domains: vec!["ads.example.com".to_string()],
            recency: None,
        };
        let kept = filters.retain(
            vec![
                result("https://example.com/a"),
                result("https://docs.example.com/b"),
                result("https://ads.example.com/c"),
                result("https://notexample.com/d"),
                result("https://example.com.evil.com/e"),
            ],
            10,
        );
        let urls: Vec<&str> = kept.iter().map(|r| r.url.as_str()).collect();
        assert_eq!(
            urls,
            ["https://example.com/a", "https://docs.example.com/b"]
        );
    }

    #[test]
    fn recency_maps_to_each_engine_spelling() {
        assert_eq!(Recency::parse("7d"), Some(Recency::Week));
        assert_eq!(Recency::Day.ddg_df(), "d");
        assert_eq!(Recency::Month.searxng_time_range(), "month");
        assert_eq!(Recency::Week.bing_qft(), "+filterui:age-lt10080");
        assert_eq!(Recency::Day.bing_api_freshness(), Some("Day"));
        // No year window in the Bing API: omit rather than narrow silently.
        assert_eq!(Recency::Year.bing_api_freshness(), None);
    }

    #[test]
    fn websearch_engine_parses_searxng_aliases() {
        assert_eq!(
            WebSearchEngine::parse("searxng"),
            Some(WebSearchEngine::Searxng)
        );
        assert_eq!(
            WebSearchEngine::parse("searx"),
            Some(WebSearchEngine::Searxng)
        );
        assert_eq!(WebSearchEngine::Searxng.as_str(), "searxng");
    }
}
