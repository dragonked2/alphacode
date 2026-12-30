//! Hunt traffic depth: HAR corpus, WebSocket probing, GraphQL probing.
//!
//! * `har` — record hunt HTTP exchanges into a per-session HAR 1.2
//!   corpus (credential header values redacted at record time),
//!   search it, and replay an entry through the scope gate. The
//!   corpus is the evidence record proof artifacts reference.
//! * `ws` — one-shot WebSocket session: connect (auth headers),
//!   send frames, collect replies within a bounded wait. Scope-gated
//!   as a network tool via its `url`.
//! * `graphql` — introspection, batch-array, and alias-amplification
//!   probing with typed verdict signals. Scope-gated via `url`.

use super::{Tool, ToolContext, ToolOutput};
use anyhow::Result;
use async_trait::async_trait;
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;

// ---------------------------------------------------------------------------
// HAR corpus
// ---------------------------------------------------------------------------

const MAX_HAR_ENTRIES: usize = 2000;
const MAX_HAR_BODY_CHARS: usize = 64 * 1024;

fn har_path(session: &str) -> Result<PathBuf> {
    Ok(crate::engagement_runtime::hunt_directory(session)?.join("traffic.har.json"))
}

fn redact_header_value(name: &str, value: &str) -> String {
    if matches!(
        name.to_ascii_lowercase().as_str(),
        "authorization" | "cookie" | "set-cookie" | "x-api-key"
    ) {
        "[redacted]".to_string()
    } else {
        value.chars().take(1024).collect()
    }
}

/// Parameters for [`har_entry`]: one recorded HTTP exchange.
pub struct HarEntryParams<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub request_headers: &'a [(String, String)],
    pub request_body: Option<&'a str>,
    pub status: u16,
    pub response_headers: &'a [(String, String)],
    pub response_body: Option<&'a str>,
    pub source_tool: &'a str,
}

/// Build one HAR 1.2 entry. Pure, so recording and tests share it.
pub fn har_entry(params: HarEntryParams<'_>) -> Value {
    let HarEntryParams {
        method,
        url,
        request_headers,
        request_body,
        status,
        response_headers,
        response_body,
        source_tool,
    } = params;
    let headers = |list: &[(String, String)]| -> Vec<Value> {
        list.iter()
            .take(100)
            .map(|(name, value)| json!({"name": name, "value": redact_header_value(name, value)}))
            .collect()
    };
    json!({
        "startedDateTime": chrono::Utc::now().to_rfc3339(),
        "time": 0,
        "request": {
            "method": method.to_ascii_uppercase(),
            "url": url,
            "httpVersion": "HTTP/1.1",
            "headers": headers(request_headers),
            "queryString": [],
            "cookies": [],
            "headersSize": -1,
            "bodySize": request_body.map_or(0, str::len),
            "postData": request_body.map(|body| json!({
                "mimeType": "application/octet-stream",
                "text": body.chars().take(MAX_HAR_BODY_CHARS).collect::<String>(),
            })),
        },
        "response": {
            "status": status,
            "statusText": "",
            "httpVersion": "HTTP/1.1",
            "headers": headers(response_headers),
            "cookies": [],
            "content": {
                "size": response_body.map_or(0, str::len),
                "mimeType": "text/plain",
                "text": response_body.map(|body| body.chars().take(MAX_HAR_BODY_CHARS).collect::<String>()),
            },
            "redirectURL": "",
            "headersSize": -1,
            "bodySize": response_body.map_or(0, str::len),
        },
        "cache": {},
        "timings": {"send": 0, "wait": 0, "receive": 0},
        "_source_tool": source_tool,
    })
}

fn load_har(session: &str) -> Result<Value> {
    let path = har_path(session)?;
    if path.is_file() {
        let text = std::fs::read_to_string(&path)?;
        let value: Value = serde_json::from_str(&text)
            .map_err(|e| anyhow::anyhow!("HAR corpus at {} is corrupt: {e}", path.display()))?;
        return Ok(value);
    }
    Ok(
        json!({"log": {"version": "1.2", "creator": {"name": "alphacode", "version": "1"}, "entries": []}}),
    )
}

fn save_har(session: &str, har: &Value) -> Result<PathBuf> {
    let path = har_path(session)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Unique staging name + retrying rename (see scope-cache writer):
    // parallel tool calls recording into one session corpus must not
    // share a staging file or lose the rename to a Windows reader.
    let tmp = path.with_extension(format!(
        "json.tmp-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    std::fs::write(&tmp, serde_json::to_string(har)?)?;
    crate::alphacode_storage::rename_replacing(&tmp, &path)?;
    Ok(path)
}

/// Append an exchange to the session HAR corpus. Returns the entry
/// index, which is the stable `evidence_ref` proof artifacts cite
/// (`har:<index>`).
pub fn record_har_entry(session: &str, entry: Value) -> Result<usize> {
    let mut har = load_har(session)?;
    let entries = har["log"]["entries"]
        .as_array_mut()
        .ok_or_else(|| anyhow::anyhow!("HAR corpus has no entries array"))?;
    if entries.len() >= MAX_HAR_ENTRIES {
        entries.remove(0);
    }
    entries.push(entry);
    let index = entries.len() - 1;
    save_har(session, &har)?;
    Ok(index)
}

fn har_entries(har: &Value) -> Vec<Value> {
    har["log"]["entries"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// Search predicate over one HAR entry (url/method/status/body).
pub fn har_entry_matches(entry: &Value, query: &str) -> bool {
    let needle = query.to_ascii_lowercase();
    let haystack = format!(
        "{} {} {} {}",
        entry["request"]["method"].as_str().unwrap_or_default(),
        entry["request"]["url"].as_str().unwrap_or_default(),
        entry["response"]["status"],
        entry["response"]["content"]["text"]
            .as_str()
            .unwrap_or_default()
    )
    .to_ascii_lowercase();
    haystack.contains(&needle)
}

#[derive(Deserialize)]
struct HarInput {
    action: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    status: Option<u16>,
    #[serde(default)]
    headers: Option<BTreeMap<String, String>>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    response_body: Option<String>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    limit: Option<usize>,
}

pub struct HarTool;

#[async_trait]
impl Tool for HarTool {
    fn name(&self) -> &str {
        "har"
    }
    fn description(&self) -> &str {
        "HAR traffic corpus for the hunt: action=record appends an exchange (credential \
         header values redacted) and returns its har:<index> evidence ref; action=search \
         finds entries by url/method/status/body substring; action=list summarizes; \
         action=replay re-sends an entry's request (scope-gated) and records the new \
         exchange. The corpus is the evidence record class-proof artifacts reference."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object", "required": ["action"],
            "properties": {
                "intent": super::intent_schema_property(),
                "action": {"type": "string", "enum": ["record", "search", "list", "replay"]},
                "url": {"type": "string", "description": "record/replay target URL (replay: overrides entry URL)."},
                "method": {"type": "string"},
                "status": {"type": "integer"},
                "headers": {"type": "object", "additionalProperties": {"type": "string"}},
                "body": {"type": "string", "description": "record: request body."},
                "response_body": {"type": "string"},
                "query": {"type": "string", "description": "search substring."},
                "index": {"type": "integer", "description": "replay: entry index."},
                "limit": {"type": "integer"}
            }
        })
    }
    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let params: HarInput = serde_json::from_value(input)?;
        match params.action.trim().to_ascii_lowercase().as_str() {
            "record" => {
                let url = params
                    .url
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("record requires url"))?;
                let headers: Vec<(String, String)> = params
                    .headers
                    .clone()
                    .unwrap_or_default()
                    .into_iter()
                    .collect();
                let entry = har_entry(HarEntryParams {
                    method: params.method.as_deref().unwrap_or("GET"),
                    url,
                    request_headers: &headers,
                    request_body: params.body.as_deref(),
                    status: params.status.unwrap_or(0),
                    response_headers: &[],
                    response_body: params.response_body.as_deref(),
                    source_tool: "har",
                });
                let index = record_har_entry(&ctx.session_id, entry)?;
                Ok(ToolOutput::new(
                    json!({"recorded": true, "index": index, "evidence_ref": format!("har:{index}")})
                        .to_string(),
                ))
            }
            "list" | "search" => {
                let har = load_har(&ctx.session_id)?;
                let limit = params.limit.unwrap_or(50).min(500);
                let query = params.query.as_deref().unwrap_or_default();
                let rows: Vec<Value> = har_entries(&har)
                    .iter()
                    .enumerate()
                    .filter(|(_, entry)| query.is_empty() || har_entry_matches(entry, query))
                    .take(limit)
                    .map(|(index, entry)| {
                        json!({
                            "index": index,
                            "evidence_ref": format!("har:{index}"),
                            "method": entry["request"]["method"],
                            "url": entry["request"]["url"],
                            "status": entry["response"]["status"],
                            "source_tool": entry["_source_tool"],
                        })
                    })
                    .collect();
                Ok(ToolOutput::new(
                    json!({"entries": rows, "count": rows.len()}).to_string(),
                ))
            }
            "replay" => {
                let har = load_har(&ctx.session_id)?;
                let entries = har_entries(&har);
                let index = params
                    .index
                    .ok_or_else(|| anyhow::anyhow!("replay requires index"))?;
                let entry = entries
                    .get(index)
                    .ok_or_else(|| anyhow::anyhow!("no HAR entry at index {index}"))?;
                let url = params.url.clone().unwrap_or_else(|| {
                    entry["request"]["url"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string()
                });
                let method = entry["request"]["method"]
                    .as_str()
                    .unwrap_or("GET")
                    .to_string();
                let body = entry["request"]["postData"]["text"]
                    .as_str()
                    .map(str::to_string);
                // Redacted credential headers are never replayed as
                // the literal "[redacted]"; the caller re-supplies
                // auth via headers when the replay needs it.
                let mut request_headers: Vec<(String, String)> = entry["request"]["headers"]
                    .as_array()
                    .map(|list| {
                        list.iter()
                            .filter_map(|h| {
                                let name = h["name"].as_str()?;
                                let value = h["value"].as_str()?;
                                (value != "[redacted]")
                                    .then(|| (name.to_string(), value.to_string()))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if let Some(extra) = &params.headers {
                    request_headers.extend(extra.iter().map(|(k, v)| (k.clone(), v.clone())));
                }
                let client = reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(30))
                    .redirect(reqwest::redirect::Policy::none())
                    .build()?;
                let mut request = client.request(
                    reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::GET),
                    &url,
                );
                for (name, value) in &request_headers {
                    request = request.header(name, value);
                }
                if let Some(body) = &body {
                    request = request.body(body.clone());
                }
                let response = request.send().await?;
                let status = response.status().as_u16();
                let response_headers: Vec<(String, String)> = response
                    .headers()
                    .iter()
                    .map(|(name, value)| {
                        (
                            name.to_string(),
                            value.to_str().unwrap_or_default().to_string(),
                        )
                    })
                    .collect();
                let text = response.text().await.unwrap_or_default();
                let new_index = record_har_entry(
                    &ctx.session_id,
                    har_entry(HarEntryParams {
                        method: &method,
                        url: &url,
                        request_headers: &request_headers,
                        request_body: body.as_deref(),
                        status,
                        response_headers: &response_headers,
                        response_body: Some(&text),
                        source_tool: "har:replay",
                    }),
                )?;
                Ok(ToolOutput::new(
                    json!({
                        // method/url actually sent, so the engagement
                        // journal can transcribe the exchange without
                        // guessing the stored entry's destination.
                        "replayed_index": index, "method": method, "url": url,
                        "status": status,
                        "evidence_ref": format!("har:{new_index}"),
                        "body_preview": text.chars().take(4096).collect::<String>(),
                    })
                    .to_string(),
                ))
            }
            other => {
                anyhow::bail!("unknown har action {other:?}. Valid: record, search, list, replay")
            }
        }
    }
}

// ---------------------------------------------------------------------------
// WebSocket probing
// ---------------------------------------------------------------------------

/// Build the upgrade request (auth headers applied). Pure.
pub fn ws_request(
    url: &str,
    headers: &BTreeMap<String, String>,
) -> Result<tokio_tungstenite::tungstenite::http::Request<()>> {
    let mut builder = tokio_tungstenite::tungstenite::http::Request::builder().uri(url);
    for (name, value) in headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    builder
        .body(())
        .map_err(|e| anyhow::anyhow!("invalid websocket request: {e}"))
}

#[derive(Deserialize)]
struct WsInput {
    url: String,
    #[serde(default)]
    headers: Option<BTreeMap<String, String>>,
    #[serde(default)]
    messages: Vec<String>,
    #[serde(default)]
    wait_secs: Option<u64>,
    #[serde(default)]
    max_frames: Option<usize>,
}

pub struct WsTool;

#[async_trait]
impl Tool for WsTool {
    fn name(&self) -> &str {
        "ws"
    }
    fn description(&self) -> &str {
        "WebSocket probe: connect to ws:// or wss:// URL with optional auth headers, send \
         text frames, collect reply frames within a bounded wait. For authz-on-subscribe, \
         cross-tenant channel, and message-injection classes HTTP tools cannot reach. \
         Scope-gated via url."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object", "required": ["url"],
            "properties": {
                "intent": super::intent_schema_property(),
                "url": {"type": "string", "description": "ws:// or wss:// endpoint."},
                "headers": {"type": "object", "additionalProperties": {"type": "string"},
                    "description": "Upgrade headers, e.g. Authorization/Cookie for an authenticated socket."},
                "messages": {"type": "array", "items": {"type": "string"},
                    "description": "Text frames to send after connect (max 32)."},
                "wait_secs": {"type": "integer", "minimum": 1, "maximum": 60},
                "max_frames": {"type": "integer", "minimum": 1, "maximum": 200}
            }
        })
    }
    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        let params: WsInput = serde_json::from_value(input)?;
        anyhow::ensure!(
            params.url.starts_with("ws://") || params.url.starts_with("wss://"),
            "url must be ws:// or wss://"
        );
        anyhow::ensure!(
            params.messages.len() <= 32,
            "at most 32 messages per session"
        );
        let request = ws_request(&params.url, &params.headers.clone().unwrap_or_default())?;
        let (mut socket, response) = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            tokio_tungstenite::connect_async(request),
        )
        .await
        .map_err(|_| anyhow::anyhow!("websocket connect timed out"))?
        .map_err(|e| anyhow::anyhow!("websocket connect failed: {e}"))?;
        let handshake_status = response.status().as_u16();
        for message in &params.messages {
            socket
                .send(tokio_tungstenite::tungstenite::Message::Text(
                    message.clone().into(),
                ))
                .await
                .map_err(|e| anyhow::anyhow!("websocket send failed: {e}"))?;
        }
        let wait = params.wait_secs.unwrap_or(10).clamp(1, 60);
        let max_frames = params.max_frames.unwrap_or(50).clamp(1, 200);
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(wait);
        let mut frames: Vec<Value> = Vec::new();
        while frames.len() < max_frames {
            match tokio::time::timeout_at(deadline, socket.next()).await {
                Ok(Some(Ok(frame))) => {
                    let (kind, text) = match &frame {
                        tokio_tungstenite::tungstenite::Message::Text(text) => {
                            ("text", text.to_string())
                        }
                        tokio_tungstenite::tungstenite::Message::Binary(bytes) => {
                            ("binary", format!("<{} bytes>", bytes.len()))
                        }
                        tokio_tungstenite::tungstenite::Message::Ping(_) => ("ping", String::new()),
                        tokio_tungstenite::tungstenite::Message::Pong(_) => ("pong", String::new()),
                        tokio_tungstenite::tungstenite::Message::Close(_) => {
                            ("close", String::new())
                        }
                        _ => ("other", String::new()),
                    };
                    let closed = kind == "close";
                    frames.push(json!({
                        "kind": kind,
                        "text": text.chars().take(4096).collect::<String>(),
                    }));
                    if closed {
                        break;
                    }
                }
                Ok(Some(Err(error))) => {
                    frames.push(json!({"kind": "error", "text": error.to_string()}));
                    break;
                }
                Ok(None) | Err(_) => break,
            }
        }
        let _ = socket.close(None).await;
        Ok(ToolOutput::new(
            json!({
                "url": params.url, "handshake_status": handshake_status,
                "sent": params.messages.len(), "frames": frames,
                "frame_count": frames.len(),
            })
            .to_string(),
        ))
    }
}

// ---------------------------------------------------------------------------
// GraphQL probing
// ---------------------------------------------------------------------------

pub const GRAPHQL_INTROSPECTION_QUERY: &str = "query IntrospectionQuery { __schema { queryType { name } mutationType { name } types { name kind fields { name } } } }";

/// Batch payload: the same operation repeated as a JSON array —
/// servers that execute every element amplify rate/OTP limits.
pub fn graphql_batch_payload(query: &str, count: usize) -> Value {
    Value::Array(
        (0..count.clamp(1, 100))
            .map(|_| json!({"query": query}))
            .collect(),
    )
}

/// Alias-amplification payload: one field aliased N times in a
/// single operation (alias-based rate-limit / cost bypass probe).
pub fn graphql_alias_payload(field: &str, args: &str, count: usize) -> String {
    let count = count.clamp(1, 200);
    let aliases: Vec<String> = (0..count)
        .map(|i| {
            if args.trim().is_empty() {
                format!("a{i}: {field}")
            } else {
                format!("a{i}: {field}({args})")
            }
        })
        .collect();
    format!("query {{ {} }}", aliases.join(" "))
}

/// Typed signals from a GraphQL response body. Pure.
pub fn graphql_signals(action: &str, status: u16, body: &str) -> Vec<String> {
    let mut signals = Vec::new();
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    match action {
        "introspect" => {
            if body.contains("__schema") && body.contains("queryType") {
                signals.push("introspection_enabled".to_string());
            }
            if body.to_ascii_lowercase().contains("introspection")
                && parsed.is_some_and(|v| v.get("errors").is_some())
            {
                signals.push("introspection_blocked".to_string());
            }
        }
        "batch" => {
            if let Some(items) = parsed.as_ref().and_then(Value::as_array) {
                signals.push(format!("batch_executed:{}", items.len()));
            } else if status >= 400 {
                signals.push("batch_rejected".to_string());
            }
        }
        "alias" => {
            if let Some(data) = parsed
                .as_ref()
                .and_then(|v| v.get("data"))
                .and_then(Value::as_object)
            {
                signals.push(format!("aliases_resolved:{}", data.len()));
            }
        }
        _ => {}
    }
    if body.contains("\"errors\"") {
        signals.push("graphql_errors_present".to_string());
    }
    signals
}

#[derive(Deserialize)]
struct GraphqlInput {
    action: String,
    url: String,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    field: Option<String>,
    #[serde(default)]
    args: Option<String>,
    #[serde(default)]
    count: Option<usize>,
    #[serde(default)]
    headers: Option<BTreeMap<String, String>>,
    #[serde(default)]
    variables: Option<Value>,
}

pub struct GraphqlTool;

#[async_trait]
impl Tool for GraphqlTool {
    fn name(&self) -> &str {
        "graphql"
    }
    fn description(&self) -> &str {
        "GraphQL depth probe: action=introspect (schema disclosure), action=batch \
         (array batching amplification), action=alias (alias amplification of one field), \
         action=query (single operation with variables). Auth headers supported. \
         Returns typed signals; a signal is a candidate, proof still needs the \
         differential. Scope-gated via url."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object", "required": ["action", "url"],
            "properties": {
                "intent": super::intent_schema_property(),
                "action": {"type": "string", "enum": ["introspect", "batch", "alias", "query"]},
                "url": {"type": "string", "description": "GraphQL endpoint URL."},
                "query": {"type": "string", "description": "batch/query operation."},
                "field": {"type": "string", "description": "alias: field name to amplify."},
                "args": {"type": "string", "description": "alias: field arguments, e.g. id: 1."},
                "count": {"type": "integer", "description": "batch/alias repetition count."},
                "headers": {"type": "object", "additionalProperties": {"type": "string"}},
                "variables": {"type": "object"}
            }
        })
    }
    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let params: GraphqlInput = serde_json::from_value(input)?;
        let action = params.action.trim().to_ascii_lowercase();
        let payload: Value = match action.as_str() {
            "introspect" => json!({"query": GRAPHQL_INTROSPECTION_QUERY}),
            "batch" => {
                let query = params
                    .query
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("batch requires query"))?;
                graphql_batch_payload(query, params.count.unwrap_or(10))
            }
            "alias" => {
                let field = params
                    .field
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("alias requires field"))?;
                json!({"query": graphql_alias_payload(field, params.args.as_deref().unwrap_or_default(), params.count.unwrap_or(20))})
            }
            "query" => {
                let query = params
                    .query
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("query requires query"))?;
                let mut payload = json!({"query": query});
                if let Some(variables) = &params.variables {
                    payload["variables"] = variables.clone();
                }
                payload
            }
            other => anyhow::bail!(
                "unknown graphql action {other:?}. Valid: introspect, batch, alias, query"
            ),
        };
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let mut request = client.post(&params.url).json(&payload);
        let mut request_headers: Vec<(String, String)> = Vec::new();
        if let Some(headers) = &params.headers {
            for (name, value) in headers {
                request = request.header(name, value);
                request_headers.push((name.clone(), value.clone()));
            }
        }
        let response = request.send().await?;
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        let signals = graphql_signals(&action, status, &text);
        // Every probe lands in the HAR corpus as evidence.
        let evidence_ref = record_har_entry(
            &ctx.session_id,
            har_entry(HarEntryParams {
                method: "POST",
                url: &params.url,
                request_headers: &request_headers,
                request_body: Some(&payload.to_string()),
                status,
                response_headers: &[],
                response_body: Some(&text),
                source_tool: "graphql",
            }),
        )
        .ok()
        .map(|index| format!("har:{index}"));
        Ok(ToolOutput::new(
            json!({
                "action": action, "method": "POST", "url": params.url, "status": status,
                "signals": signals, "evidence_ref": evidence_ref,
                "body_preview": text.chars().take(8192).collect::<String>(),
            })
            .to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn har_round_trip_redacts_credentials_and_searches() {
        let entry = har_entry(HarEntryParams {
            method: "GET",
            url: "https://example.com/api/users/2",
            request_headers: &[("Authorization".into(), "Bearer secret".into())],
            request_body: None,
            status: 200,
            response_headers: &[],
            response_body: Some("{\"email\":\"owner@example.com\"}"),
            source_tool: "httpflow",
        });
        let text = serde_json::to_string(&entry).unwrap();
        assert!(!text.contains("Bearer secret"), "credential value redacted");
        assert!(text.contains("[redacted]"));
        let back: Value = serde_json::from_str(&text).unwrap();
        assert!(har_entry_matches(&back, "users/2"));
        assert!(har_entry_matches(&back, "owner@example.com"));
        assert!(!har_entry_matches(&back, "admin"));
        assert_eq!(back["request"]["method"], "GET");
        assert_eq!(back["response"]["status"], 200);
    }

    #[test]
    fn graphql_builders_and_signals() {
        let batch = graphql_batch_payload("query { me { id } }", 5);
        assert_eq!(batch.as_array().unwrap().len(), 5);
        let alias = graphql_alias_payload("user", "id: 1", 3);
        assert_eq!(
            alias,
            "query { a0: user(id: 1) a1: user(id: 1) a2: user(id: 1) }"
        );
        assert_eq!(
            graphql_signals(
                "introspect",
                200,
                "{\"data\":{\"__schema\":{\"queryType\":{\"name\":\"Query\"}}}}"
            ),
            vec!["introspection_enabled".to_string()]
        );
        assert_eq!(
            graphql_signals("batch", 200, "[{\"data\":{}},{\"data\":{}}]"),
            vec!["batch_executed:2".to_string()]
        );
        assert_eq!(
            graphql_signals("alias", 200, "{\"data\":{\"a0\":1,\"a1\":2}}"),
            vec!["aliases_resolved:2".to_string()]
        );
    }

    #[test]
    fn ws_request_carries_auth_headers() {
        let mut headers = BTreeMap::new();
        headers.insert("Authorization".to_string(), "Bearer x".to_string());
        let request = ws_request("wss://example.com/socket", &headers).unwrap();
        assert_eq!(request.uri().to_string(), "wss://example.com/socket");
        assert_eq!(request.headers()["authorization"], "Bearer x");
    }
}
