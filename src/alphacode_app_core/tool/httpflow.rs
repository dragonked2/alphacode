use super::{Tool, ToolContext, ToolOutput};
use anyhow::{Context as _, Result};
use async_trait::async_trait;
use scraper::{Html, Selector};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;
use url::Url;

const MAX_RESPONSE_SIZE: usize = 5 * 1024 * 1024; // 5MB
const MAX_REDIRECTS: usize = 10;

async fn read_response_body(mut response: reqwest::Response) -> Result<String> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .context("Failed to read response body")?
    {
        if chunk.len() > MAX_RESPONSE_SIZE.saturating_sub(body.len()) {
            anyhow::bail!("Response exceeds the {} byte limit", MAX_RESPONSE_SIZE);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// Shared cookie jar across requests in a session.
type CookieJar = Arc<RwLock<HashMap<String, String>>>;
type CookieSessions = HashMap<(String, String, String), CookieJar>;

pub struct HttpFlowTool {
    client: reqwest::Client,
    sessions: Arc<RwLock<CookieSessions>>,
}

impl HttpFlowTool {
    pub fn new() -> Self {
        // Dedicated client for this tool. We deliberately do NOT use reqwest's
        // built-in cookie_store: it would share cookies across every named
        // session. Instead, each named session gets its own jar below and we
        // attach the `cookie` header manually so sessions stay isolated.
        let client = reqwest::Client::builder()
            .user_agent(crate::alphacode_provider_core::ALPHACODE_USER_AGENT)
            .connect_timeout(std::time::Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|error| {
                crate::logging::warn(&format!(
                    "httpflow client setup failed: {error}; retrying without optional settings"
                ));
                // Review-28: do not panic if even the minimal client fails
                // to build. `Client::new()` is the last-resort fallback; log
                // loudly because its default redirect policy differs from
                // the `Policy::none()` this tool requires, so callers can
                // see the degraded setup instead of the process dying here.
                crate::logging::warn(
                    "httpflow: minimal client build also failed; falling back to Client::new() \
                     (default redirect policy, not Policy::none())",
                );
                reqwest::Client::new()
            });

        Self {
            client,
            sessions: Arc::new(RwLock::new(HashMap::new())),
        }
    }
}

#[derive(Clone, Deserialize)]
struct HttpFlowInput {
    // `action` is optional on purpose: models frequently call httpflow with
    // just `{"url": "..."}`. Defaulting to `request` lets those calls succeed
    // instead of failing with "missing field `action`".
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    session: Option<String>,
    #[serde(default)]
    actor_a: Option<String>,
    #[serde(default)]
    actor_b: Option<String>,
    #[serde(default)]
    missing_url: Option<String>,
    #[serde(default)]
    marker: Option<String>,
    preview_comparison: Option<PreviewComparison>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    headers: Option<HashMap<String, String>>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    follow_redirects: Option<bool>,
    #[serde(default)]
    extract_csrf: Option<bool>,
    #[serde(default)]
    csrf_selector: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u64_from_string_or_number"
    )]
    timeout: Option<u64>,
}

#[derive(Clone, Deserialize)]
struct PreviewComparison {
    public: ContentSample,
    tested: ContentSample,
    entitled: Option<ContentSample>,
}

#[derive(Clone, Deserialize)]
struct ContentSample {
    object_id: String,
    text: String,
}

fn compare_preview(samples: &PreviewComparison) -> Result<ToolOutput> {
    let public = &samples.public;
    let tested = &samples.tested;
    let entitled = samples.entitled.as_ref();
    anyhow::ensure!(
        !public.object_id.trim().is_empty()
            && public.object_id == tested.object_id
            && entitled.is_none_or(|sample| sample.object_id == public.object_id),
        "compare_preview requires the same nonempty object ID in every capture"
    );
    let verdict = if tested.text == public.text {
        "same_as_public_preview"
    } else if entitled.is_some_and(|sample| sample.text == tested.text)
        && !tested.text.trim().is_empty()
    {
        "matches_entitled_control"
    } else {
        "inconclusive_difference"
    };
    Ok(ToolOutput::new(
        json!({
            "comparison": verdict,
            "public_characters": public.text.chars().count(),
            "tested_characters": tested.text.chars().count(),
            "entitled_characters": entitled.map(|sample| sample.text.chars().count()),
            "interpretation": "Exact comparison of supplied content fields. Verify the captures, actor entitlements and the specific protected bytes before reporting."
        })
        .to_string(),
    ))
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct HttpResponse {
    status: u16,
    headers: HashMap<String, String>,
    body: String,
    url: String,
    redirect_chain: Vec<String>,
    cookies: Vec<String>,
}

#[async_trait]
impl Tool for HttpFlowTool {
    fn name(&self) -> &str {
        "httpflow"
    }

    fn description(&self) -> &str {
        "Stateful HTTP flow tool with cookie-jar sessions, CSRF token extraction, and correct \
         redirect handling. Maintains session state across requests. Handles POST→303→GET \
         redirect chains correctly (unlike curl -L which re-POSTs). Use for multi-step web \
         workflows: login, form submission, API chaining, authenticated testing."
    }

    fn parameters_schema(&self) -> Value {
        let content_sample = json!({
            "type": "object",
            "properties": {
                "object_id": {"type":"string"},
                "text": {"type":"string", "description":"Complete decoded protected field from the captured response. Exclude metadata, omitted content, and summaries."}
            },
            "required": ["object_id", "text"]
        });
        json!({
            "type": "object",
            "properties": {
                "intent": super::intent_schema_property(),
                "action": {
                    "type": "string",
                    "enum": ["request", "compare_actors", "compare_preview", "get_csrf", "clear_session", "show_cookies"],
                    "description": "request sends HTTP; compare_actors uses two cookie sessions and a missing-object control; compare_preview compares already captured content offline; get_csrf extracts a token; clear_session and show_cookies manage a named session."
                },
                "session": {
                    "type": "string",
                    "description": "Session name for cookie persistence (default: 'default')."
                },
                "url": {
                    "type": "string",
                    "description": "Target URL. Required for request and get_csrf."
                },
                "actor_a": {"type":"string", "description":"compare_actors: established session label for the test actor."},
                "actor_b": {"type":"string", "description":"compare_actors: distinct established session label for the resource owner."},
                "missing_url": {"type":"string", "description":"compare_actors: explicitly authorized missing-object control on the same origin."},
                "marker": {"type":"string", "description":"compare_actors: optional owned fixture marker to check in each response."},
                "preview_comparison": {
                    "type": "object",
                    "description": "compare_preview: complete same-object content captures from the public baseline, the tested actor and optionally an entitled control. No HTTP requests are sent.",
                    "properties": {"public": content_sample, "tested": content_sample, "entitled": content_sample},
                    "required": ["public", "tested"]
                },
                "method": {
                    "type": "string",
                    "enum": ["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"],
                    "description": "HTTP method (default: GET)."
                },
                "headers": {
                    "type": "object",
                    "description": "Custom HTTP headers.",
                    "additionalProperties": { "type": "string" }
                },
                "body": {
                    "type": "string",
                    "description": "Request body (for POST/PUT/PATCH)."
                },
                "follow_redirects": {
                    "type": "boolean",
                    "description": "Follow 3xx redirects with correct method switching (default: true). POST→303/301/302 becomes GET."
                },
                "extract_csrf": {
                    "type": "boolean",
                    "description": "Extract CSRF token from response HTML and include in output."
                },
                "csrf_selector": {
                    "type": "string",
                    "description": "CSS selector for CSRF token input (default: 'input[name=csrf], input[name=_token], input[name=csrf_token], input[name=_csrf]')."
                },
                "timeout": {
                    "type": "integer",
                    "description": "Per-request timeout in seconds (default: 60, max: 120)."
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        // Be maximally tolerant of what providers send:
        // - stringified JSON (`"{\"action\": ...}"`, double-encoded)
        // - single-element array wrapping the object
        // - bare URL string
        // - null / empty (model called with no args)
        // All of these previously surfaced as
        // "arguments must be a JSON object, got ..." which models could not
        // recover from. Normalize first, then give a *specific* error.
        let input = normalize_httpflow_input(input);
        let params: HttpFlowInput = serde_json::from_value(input).map_err(|err| {
            anyhow::anyhow!(
                "httpflow arguments not understood ({err}). Send an object like \
                 {{\"action\": \"request\", \"url\": \"https://...\", \
                 \"method\": \"GET\"}}. `action` is one of \
                 request, compare_actors, compare_preview, get_csrf, clear_session, show_cookies (defaults to \
                 `request` when `url` is given)."
            )
        })?;
        // Default: a bare `{"url": "..."}` means `request`.
        let action = params
            .action
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if params.url.as_deref().is_some_and(|u| !u.trim().is_empty()) {
                    "request"
                } else {
                    ""
                }
            });
        if action.is_empty() {
            return Err(anyhow::anyhow!(
                "httpflow needs `action` (or `url`). Send an object like \
                 {{\"action\": \"request\", \"url\": \"https://...\", \"method\": \"GET\"}}. \
                 Valid actions: request, compare_actors, compare_preview, get_csrf, clear_session, show_cookies."
            ));
        }
        let session_name = params.session.as_deref().unwrap_or("default");

        match action {
            "request" => self.send_request(&params, session_name, &ctx).await,
            "compare_actors" => self.compare_actors(&params, &ctx).await,
            "compare_preview" => compare_preview(params.preview_comparison.as_ref().context(
                "compare_preview requires preview_comparison with public and tested captures",
            )?),
            "get_csrf" => {
                self.get_csrf_token(&params, session_name, &ctx.session_id)
                    .await
            }
            "clear_session" => self.clear_session(session_name, &ctx.session_id).await,
            "show_cookies" => self.show_cookies(session_name, &ctx.session_id).await,
            _ => Err(anyhow::anyhow!(
                "Unknown action: {}. Use request, compare_actors, compare_preview, get_csrf, clear_session, or show_cookies.",
                action
            )),
        }
    }
}

fn normalize_httpflow_input(input: Value) -> Value {
    match &input {
        Value::String(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Value::Object(serde_json::Map::new());
            }
            // Bare URL sent as a raw string.
            if (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
                && !trimmed.contains(char::is_whitespace)
                && trimmed.len() < 4096
            {
                let mut map = serde_json::Map::new();
                map.insert("url".to_string(), Value::String(trimmed.to_string()));
                return Value::Object(map);
            }
            // Try up to 3 levels of stringified JSON (double-encoded).
            let mut current = trimmed.to_string();
            for _ in 0..3 {
                if current.is_empty() {
                    break;
                }
                match serde_json::from_str::<Value>(&current) {
                    Ok(Value::Object(_)) => {
                        return serde_json::from_str(&current)
                            .unwrap_or(Value::Object(serde_json::Map::new()));
                    }
                    Ok(Value::String(inner)) => {
                        current = inner;
                        continue;
                    }
                    Ok(Value::Array(arr)) if arr.len() == 1 => {
                        // Guarded by `arr.len() == 1`; `unwrap_or` keeps this
                        // panic-free even if the guard ever changes.
                        return normalize_httpflow_input(
                            arr.into_iter().next().unwrap_or(Value::Null),
                        );
                    }
                    Ok(_) => break,
                    Err(_) => break,
                }
            }
            Value::Object(serde_json::Map::new())
        }
        Value::Array(arr) if arr.len() == 1 => {
            normalize_httpflow_input(arr.first().cloned().unwrap_or(Value::Null))
        }
        Value::Object(_) => input,
        // Null, number, bool, empty array: let serde report the specific
        // missing field instead of a generic type error.
        _ => Value::Object(serde_json::Map::new()),
    }
}

impl HttpFlowTool {
    async fn compare_actors(
        &self,
        params: &HttpFlowInput,
        ctx: &ToolContext,
    ) -> Result<ToolOutput> {
        use sha2::{Digest, Sha256};
        let actor_a = params
            .actor_a
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("compare_actors requires actor_a"))?;
        let actor_b = params
            .actor_b
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("compare_actors requires actor_b"))?;
        anyhow::ensure!(
            actor_a != actor_b,
            "compare_actors requires distinct actor session labels"
        );
        anyhow::ensure!(
            params
                .method
                .as_deref()
                .is_none_or(|m| m.eq_ignore_ascii_case("GET"))
                && params.body.is_none()
                && params.headers.is_none(),
            "compare_actors accepts only GET without custom headers or a body; establish each actor session separately"
        );
        anyhow::ensure!(
            params
                .marker
                .as_ref()
                .is_none_or(|m| !m.is_empty() && m.len() <= 256),
            "marker must contain 1–256 bytes"
        );
        let target = params
            .url
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("compare_actors requires url"))?;
        let missing = params
            .missing_url
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("compare_actors requires missing_url"))?;
        let target_url = Url::parse(target)?;
        let missing_url = Url::parse(missing)?;
        anyhow::ensure!(
            matches!(target_url.scheme(), "http" | "https")
                && target_url.host_str().is_some()
                && target_url.username().is_empty()
                && target_url.password().is_none()
                && target_url.fragment().is_none()
                && missing_url.username().is_empty()
                && missing_url.password().is_none()
                && missing_url.fragment().is_none()
                && target_url.origin() == missing_url.origin()
                && target_url != missing_url,
            "url and missing_url must be distinct HTTP(S) URLs on the same origin without credentials or fragments"
        );
        for url in [target, missing] {
            super::scope::enforce_call(ctx, self.name(), &json!({"url":url}))
                .map_err(anyhow::Error::msg)?;
        }
        let origin = target_url.origin().ascii_serialization();
        let sessions = self.sessions.read().await;
        let key = |actor: &str| (ctx.session_id.clone(), actor.to_string(), origin.clone());
        let a = sessions.get(&key(actor_a)).cloned().ok_or_else(|| {
            anyhow::anyhow!("actor_a has no established cookie session for this origin")
        })?;
        let b = sessions.get(&key(actor_b)).cloned().ok_or_else(|| {
            anyhow::anyhow!("actor_b has no established cookie session for this origin")
        })?;
        drop(sessions);
        let a_cookies = a.read().await.clone();
        let b_cookies = b.read().await.clone();
        anyhow::ensure!(
            !a_cookies.is_empty() && !b_cookies.is_empty() && a_cookies != b_cookies,
            "actor cookie jars must be nonempty and distinct; session validity and ownership still require independent verification"
        );

        let rate = super::scope::session_scope_policy(&ctx.session_id)
            .map(|p| p.max_rate_rps)
            .filter(|r| *r > 0)
            .unwrap_or(1)
            .min(10);
        let pacing = std::time::Duration::from_secs_f64(1.0 / f64::from(rate));
        let mut rows = Vec::new();
        let mut rate_limited = false;
        for (index, (role, actor, url)) in [
            ("test_actor", actor_a, target),
            ("owner_control", actor_b, target),
            ("missing_control", actor_a, missing),
        ]
        .into_iter()
        .enumerate()
        {
            if index > 0 {
                tokio::time::sleep(pacing).await;
            }
            let mut request = params.clone();
            request.url = Some(url.to_string());
            request.method = Some("GET".to_string());
            request.follow_redirects = Some(false);
            request.extract_csrf = Some(false);
            let output = self
                .send_request(&request, actor, ctx)
                .await
                .map_err(|error| anyhow::anyhow!("compare_actors stopped at {role}: {error}"))?;
            let status: u16 = output
                .output
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .and_then(|value| value.parse().ok())
                .ok_or_else(|| anyhow::anyhow!("compare_actors could not parse {role} response"))?;
            let body = output
                .output
                .split_once("\n\n")
                .map(|(_, body)| body)
                .unwrap_or("");
            let truncated = body.contains("\n\n[truncated, ");
            let marker_present = params.marker.as_ref().and_then(|marker| {
                if body.contains(marker) {
                    Some(true)
                } else if truncated {
                    None
                } else {
                    Some(false)
                }
            });
            rows.push(json!({"role":role,"session":actor,"url":url,"status":status,"sample_bytes":body.len(),"sample_sha256":format!("{:x}",Sha256::digest(body.as_bytes())),"body_truncated":truncated,"marker_present":marker_present}));
            if status == 429 {
                rate_limited = true;
                break;
            }
        }
        Ok(ToolOutput::new(serde_json::to_string_pretty(
            &json!({"complete":rows.len() == 3 && !rate_limited,"rate_limited":rate_limited,"observations":rows,"interpretation":"Signals only: confirm session validity, owned fixtures, intended policy, response semantics and independent reproduction before claiming a vulnerability. Redirects were not followed; bodies may be truncated by the request output limit."}),
        )?))
    }

    async fn get_session_cookies(
        &self,
        owner: &str,
        session_name: &str,
        url: &str,
    ) -> Result<CookieJar> {
        let parsed = Url::parse(url)?;
        anyhow::ensure!(
            matches!(parsed.scheme(), "http" | "https")
                && parsed.host_str().is_some()
                && parsed.username().is_empty()
                && parsed.password().is_none(),
            "httpflow requires an HTTP(S) URL without embedded credentials"
        );
        let origin = parsed.origin().ascii_serialization();
        let mut sessions = self.sessions.write().await;
        Ok(sessions
            .entry((owner.to_string(), session_name.to_string(), origin))
            .or_insert_with(|| Arc::new(RwLock::new(HashMap::new())))
            .clone())
    }

    fn parse_cookies_from_headers(headers: &reqwest::header::HeaderMap) -> HashMap<String, String> {
        let mut cookies = HashMap::new();
        for value in headers.get_all(reqwest::header::SET_COOKIE).iter() {
            if let Ok(cookie_str) = value.to_str() {
                // Parse "name=value; ..." format
                if let Some(pair) = cookie_str.split(';').next()
                    && let Some((name, value)) = pair.split_once('=')
                {
                    cookies.insert(name.trim().to_string(), value.trim().to_string());
                }
            }
        }
        cookies
    }

    async fn send_request(
        &self,
        params: &HttpFlowInput,
        session_name: &str,
        ctx: &ToolContext,
    ) -> Result<ToolOutput> {
        let url = params
            .url
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("URL is required"))?;

        let method = params.method.as_deref().unwrap_or("GET").to_uppercase();
        let follow = params.follow_redirects.unwrap_or(true);
        let initial_origin = Url::parse(url)?.origin();
        let explicit_cookie_headers = params
            .headers
            .iter()
            .flat_map(|headers| headers.keys())
            .filter(|name| name.eq_ignore_ascii_case("cookie"))
            .count();
        anyhow::ensure!(
            explicit_cookie_headers <= 1,
            "Supply a single Cookie header. Header names are case-insensitive."
        );

        let mut redirect_chain = Vec::new();
        let mut current_url = url.to_string();
        let mut current_method = method.clone();
        let mut current_body = params.body.clone();
        let mut all_cookies: Vec<String> = Vec::new();

        for hop in 0..MAX_REDIRECTS {
            // Build request
            let parsed_url =
                Url::parse(&current_url).context(format!("Invalid URL: {}", current_url))?;
            let cookies = self
                .get_session_cookies(&ctx.session_id, session_name, &current_url)
                .await?;

            let mut request_builder = match current_method.as_str() {
                "GET" => self.client.get(&current_url),
                "POST" => self.client.post(&current_url),
                "PUT" => self.client.put(&current_url),
                "DELETE" => self.client.delete(&current_url),
                "PATCH" => self.client.patch(&current_url),
                "HEAD" => self.client.head(&current_url),
                "OPTIONS" => self.client.request(reqwest::Method::OPTIONS, &current_url),
                _ => self.client.get(&current_url),
            };

            // Per-request timeout (default 60s, max 120s) so a slow server
            // cannot block the agent turn indefinitely.
            //
            // `0` is treated as "unset" rather than passed through. `Duration::from_secs(0)`
            // fails every request instantly, so a caller writing
            // `{"timeout": 0}` to mean "no limit" got a wall of transport
            // errors instead of a working request.
            let timeout_secs = match params.timeout {
                Some(0) | None => 60,
                Some(n) => n.min(120),
            };
            request_builder = request_builder.timeout(std::time::Duration::from_secs(timeout_secs));

            let same_origin = parsed_url.origin() == initial_origin;
            if same_origin && explicit_cookie_headers == 1 {
                if hop == 0 {
                    anyhow::ensure!(
                        cookies.read().await.is_empty(),
                        "This session already has stored cookies for the URL. Remove the explicit Cookie header or use a new session."
                    );
                }
            } else {
                let jar = cookies.read().await;
                if !jar.is_empty() {
                    let cookie_header: Vec<String> =
                        jar.iter().map(|(k, v)| format!("{}={}", k, v)).collect();
                    request_builder = request_builder.header("cookie", cookie_header.join("; "));
                }
            }

            // Add custom headers
            if let Some(headers) = &params.headers
                && same_origin
            {
                for (key, value) in headers {
                    request_builder = request_builder.header(key.as_str(), value.as_str());
                }
            }

            // Add body for POST/PUT/PATCH
            if let Some(ref body) = current_body
                && !body.is_empty()
            {
                // Check if body looks like JSON
                if body.trim_start().starts_with('{') || body.trim_start().starts_with('[') {
                    request_builder = request_builder
                        .header("content-type", "application/json")
                        .body(body.clone());
                } else {
                    request_builder = request_builder
                        .header("content-type", "application/x-www-form-urlencoded")
                        .body(body.clone());
                }
            }

            // Set referer
            let response = request_builder
                .send()
                .await
                .context(format!("Request to {} failed", current_url))?;

            let status = status_from_response(&response);
            let response_url = response.url().to_string();
            let response_headers: HashMap<String, String> = response
                .headers()
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
                .collect();

            // Store cookies from response
            let new_cookies = Self::parse_cookies_from_headers(response.headers());
            {
                let mut jar = cookies.write().await;
                for (k, v) in &new_cookies {
                    jar.insert(k.clone(), v.clone());
                    all_cookies.push(k.clone());
                }
            }

            // Read response body
            let body = read_response_body(response).await?;

            // Detect an actual challenge, not merely delivery through a CDN.
            if Self::detect_bot_protection(status, &body, &response_headers) {
                return Err(anyhow::anyhow!(
                    "Response classified as a likely bot-protection challenge (HTTP {}). \
                     The requested resource's status remains unverified.",
                    status
                ));
            }

            // Handle redirects
            if follow && is_redirect(status) {
                let location = response_headers
                    .get("location")
                    .or_else(|| response_headers.get("Location"));

                if let Some(location) = location {
                    // Resolve relative URL
                    let base = Url::parse(&current_url)?;
                    let redirect_url = base
                        .join(location)
                        .context(format!("Invalid redirect URL: {}", location))?
                        .to_string();

                    redirect_chain.push(current_url.clone());

                    // A redirect is the cheapest way for an allowed request to
                    // leave the engagement, so every hop is re-checked against
                    // the session scope before it is followed. This loop had no
                    // validation at all before: not scope, and not even the
                    // SSRF guard `webfetch` applies.
                    if let Err(reason) = crate::alphacode_app_core::tool::scope::check_redirect(
                        ctx.session_id.as_str(),
                        "httpflow",
                        url,
                        &redirect_url,
                    ) {
                        return Err(anyhow::anyhow!("{reason}"));
                    }

                    // POST → 303 always becomes GET
                    // POST → 301/302 becomes GET (browser convention)
                    // Other redirects preserve method
                    current_method = if matches!(status, 301..=303) && current_method == "POST" {
                        current_body = None; // GET has no body
                        "GET".to_string()
                    } else {
                        current_method
                    };

                    current_url = redirect_url;
                    continue;
                }
            }

            // Terminal response
            let csrf_token = if params.extract_csrf.unwrap_or(false) {
                self.extract_csrf_token(&body, params.csrf_selector.as_deref())
            } else {
                None
            };

            let result = HttpResponse {
                status,
                headers: response_headers.clone(),
                body: body.clone(),
                url: response_url.clone(),
                redirect_chain: redirect_chain.clone(),
                cookies: all_cookies.clone(),
            };

            let mut output = format!(
                "HTTP {} {}\nURL: {}\n",
                result.status,
                status_text(result.status),
                result.url
            );

            if !result.redirect_chain.is_empty() {
                output.push_str(&format!(
                    "Redirect chain: {}\n",
                    result.redirect_chain.join(" → ")
                ));
            }

            let important_headers = ["location", "content-type", "x-frame-options"];
            for h in &important_headers {
                if let Some(val) = result.headers.get(*h) {
                    output.push_str(&format!("{}: {}\n", h, val));
                }
            }

            if !result.cookies.is_empty() {
                output.push_str(&format!(
                    "Cookie names set: {}\n",
                    result.cookies.join(", ")
                ));
            }

            if let Some(token) = csrf_token {
                output.push_str(&format!("\nCSRF token: {}\n", token));
            }

            output.push_str(&format!("\n{}", truncate_body(&body, 30000)));

            return Ok(ToolOutput::new(output));
        }

        Err(anyhow::anyhow!(
            "Too many redirects ({}). Last URL: {}",
            MAX_REDIRECTS,
            current_url
        ))
    }

    async fn get_csrf_token(
        &self,
        params: &HttpFlowInput,
        session_name: &str,
        owner: &str,
    ) -> Result<ToolOutput> {
        let url = params
            .url
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("URL is required"))?;

        // First fetch the page
        let cookies = self.get_session_cookies(owner, session_name, url).await?;
        let mut request_builder = self.client.get(url);
        let timeout_secs = match params.timeout {
            Some(0) | None => 60,
            Some(n) => n.min(120),
        };
        request_builder = request_builder.timeout(std::time::Duration::from_secs(timeout_secs));
        if let Some(headers) = &params.headers {
            for (key, value) in headers {
                request_builder = request_builder.header(key.as_str(), value.as_str());
            }
        }

        // Attach cookies from jar
        {
            let jar = cookies.read().await;
            if !jar.is_empty() {
                let cookie_header: Vec<String> =
                    jar.iter().map(|(k, v)| format!("{}={}", k, v)).collect();
                request_builder = request_builder.header("cookie", cookie_header.join("; "));
            }
        }

        let response = request_builder
            .send()
            .await
            .context(format!("Failed to fetch {}", url))?;
        if response.status().is_redirection() {
            return Err(anyhow::anyhow!(
                "CSRF page redirected; use the request action to follow only permitted redirects before extracting a token"
            ));
        }

        // Store cookies
        let new_cookies = Self::parse_cookies_from_headers(response.headers());
        {
            let mut jar = cookies.write().await;
            for (k, v) in &new_cookies {
                jar.insert(k.clone(), v.clone());
            }
        }

        let body = read_response_body(response).await?;

        // Extract CSRF token
        let selector = params.csrf_selector.as_deref().unwrap_or(
            "input[name=csrf], input[name=_token], input[name=csrf_token], input[name=_csrf]",
        );

        match self.extract_csrf_token(&body, Some(selector)) {
            Some(token) => Ok(ToolOutput::new(format!(
                "CSRF token extracted: {}\n\nSelector: {}",
                token, selector
            ))),
            None => Ok(ToolOutput::new(format!(
                "No CSRF token found.\nSelector tried: {}\n\nTip: Inspect the page HTML and provide a custom csrf_selector.",
                selector
            ))),
        }
    }

    fn extract_csrf_token(&self, html: &str, selector: Option<&str>) -> Option<String> {
        let document = Html::parse_document(html);
        let selector_str = selector.unwrap_or(
            "input[name=csrf], input[name=_token], input[name=csrf_token], input[name=_csrf]",
        );

        if let Ok(sel) = Selector::parse(selector_str) {
            for el in document.select(&sel) {
                if let Some(value) = el.value().attr("value") {
                    return Some(value.to_string());
                }
            }
        }

        // Fallback: look for meta tags
        if let Ok(sel) = Selector::parse("meta[name=csrf-token], meta[name=_csrf]") {
            for el in document.select(&sel) {
                if let Some(content) = el.value().attr("content") {
                    return Some(content.to_string());
                }
            }
        }

        None
    }

    async fn clear_session(&self, session_name: &str, owner: &str) -> Result<ToolOutput> {
        let mut sessions = self.sessions.write().await;
        sessions
            .retain(|(session_owner, name, _), _| session_owner != owner || name != session_name);
        Ok(ToolOutput::new(format!(
            "Session '{}' cleared. Cookies deleted.",
            session_name
        )))
    }

    async fn show_cookies(&self, session_name: &str, owner: &str) -> Result<ToolOutput> {
        let sessions = self.sessions.read().await;
        let matching: Vec<_> = sessions
            .iter()
            .filter(|((session_owner, name, _), _)| session_owner == owner && name == session_name)
            .map(|((_, _, origin), jar)| (origin.clone(), Arc::clone(jar)))
            .collect();
        drop(sessions);
        if matching.is_empty() {
            return Ok(ToolOutput::new(format!(
                "Session '{}': not found (no requests made yet).",
                session_name
            )));
        }
        let mut output = format!("Session '{}': cookies by origin\n", session_name);
        for (origin, jar) in matching {
            let jar = jar.read().await;
            output.push_str(&format!("\n{}: {} cookies\n", origin, jar.len()));
            for (k, v) in jar.iter() {
                output.push_str(&format!("  {}={}\n", k, v));
            }
        }
        Ok(ToolOutput::new(output))
    }

    /// Detect a likely bot-protection challenge, not a CDN serving ordinary content.
    ///
    /// Cloudflare's `server` and `cf-ray` headers can be present on normal 200
    /// responses, so they are not challenge evidence on their own. A challenge
    /// is recognized by an explicit mitigation header, a known challenge body,
    /// or a blocked response carrying a provider/challenge marker.
    fn detect_bot_protection(status: u16, body: &str, headers: &HashMap<String, String>) -> bool {
        let body = body.to_ascii_lowercase();
        let explicit_challenge_header = headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("cf-mitigated")
                && value.trim().eq_ignore_ascii_case("challenge")
        });
        if explicit_challenge_header {
            return true;
        }

        let provider_marker = ["datadome", "cloudflare", "perimeterx", "akamai bot manager"]
            .iter()
            .any(|marker| body.contains(marker));
        let strong_challenge_marker = [
            "cf-chl-",
            "challenge-platform",
            "checking your browser",
            "verify you are human",
            "are you a robot",
        ]
        .iter()
        .any(|marker| body.contains(marker));
        let captcha_marker = body.contains("captcha")
            && ["verify", "challenge", "human", "robot"]
                .iter()
                .any(|marker| body.contains(marker));

        if matches!(status, 403 | 429 | 503) {
            // A provider name on a blocked response is useful evidence. A
            // generic application 403/429 is not automatically a bot defense.
            provider_marker || strong_challenge_marker || captcha_marker
        } else {
            // For successful-status challenge pages require specific challenge
            // content. Generic `server: cloudflare` / `cf-ray` headers are
            // deliberately ignored because they also describe normal CDN traffic.
            strong_challenge_marker
                || captcha_marker
                || (provider_marker && body.contains("challenge"))
        }
    }
}

fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn status_from_response(response: &reqwest::Response) -> u16 {
    response.status().as_u16()
}

fn status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        500 => "Internal Server Error",
        _ => "",
    }
}

fn truncate_body(body: &str, max_chars: usize) -> String {
    if body.chars().count() <= max_chars {
        body.to_string()
    } else {
        let truncated: String = body.chars().take(max_chars).collect();
        format!(
            "{}...\n\n[truncated, {} chars total]",
            truncated,
            body.chars().count()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_cloudflare_delivery_headers_are_not_a_bot_challenge() {
        let headers = HashMap::from([
            ("server".to_string(), "cloudflare".to_string()),
            ("cf-ray".to_string(), "example-ray-id".to_string()),
        ]);

        assert!(!HttpFlowTool::detect_bot_protection(
            200,
            "<html><title>Application</title><body>Welcome</body></html>",
            &headers,
        ));
    }

    #[test]
    fn explicit_cloudflare_mitigation_header_marks_a_200_challenge() {
        let headers = HashMap::from([("cf-mitigated".to_string(), "challenge".to_string())]);

        assert!(HttpFlowTool::detect_bot_protection(
            200,
            "challenge page",
            &headers
        ));
    }

    #[test]
    fn challenge_body_is_detected_without_relying_on_status_code() {
        let headers = HashMap::new();

        assert!(HttpFlowTool::detect_bot_protection(
            200,
            "<html><title>Just a moment...</title><div id=\"cf-chl-widget\"></div></html>",
            &headers,
        ));
    }

    #[test]
    fn ordinary_application_forbidden_response_is_not_mislabeled_as_bot_protection() {
        let headers = HashMap::new();

        assert!(!HttpFlowTool::detect_bot_protection(
            403,
            "Access denied: this account cannot view the requested record.",
            &headers,
        ));
    }

    #[test]
    fn generic_just_a_moment_copy_is_not_a_bot_challenge() {
        let headers = HashMap::new();

        assert!(!HttpFlowTool::detect_bot_protection(
            200,
            "<html><body>Just a moment while your report loads.</body></html>",
            &headers,
        ));
    }

    #[tokio::test]
    async fn preview_comparison_distinguishes_withheld_metadata_from_content() {
        let tool = HttpFlowTool::new();
        let context = || ToolContext {
            session_id: "preview-fixture".into(),
            message_id: "m".into(),
            tool_call_id: "c".into(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: super::super::ToolExecutionMode::Direct,
        };
        let public = json!({"object_id":"post-1","text":"نص المعاينة"});
        let tested = json!({
            "object_id":"post-1",
            "text":"نص المعاينة",
            "paywall":{"locked":true,"hiddenCharacters":303,"lockedImages":[{"width":640,"height":480}]}
        });
        let entitled = json!({"object_id":"post-1","text":"نص المعاينة. owned-private-marker"});
        let request = |tested: Value, entitled: Option<Value>| {
            json!({
                "action": "compare_preview",
                "preview_comparison": {"public":public,"tested":tested,"entitled":entitled}
            })
        };
        for (tested, control, expected) in [
            (tested, Some(entitled.clone()), "same_as_public_preview"),
            (
                entitled.clone(),
                Some(entitled.clone()),
                "matches_entitled_control",
            ),
            (entitled.clone(), None, "inconclusive_difference"),
            (
                json!({"object_id":"post-1","text":"نص المعاينة."}),
                Some(entitled),
                "inconclusive_difference",
            ),
        ] {
            let output = tool
                .execute(request(tested, control), context())
                .await
                .unwrap();
            let observation: Value = serde_json::from_str(&output.output).unwrap();
            assert_eq!(observation["comparison"], expected);
            assert!(!output.output.contains("owned-private-marker"));
        }
        let other = json!({"object_id":"post-2","text":"نص المعاينة"});
        assert!(tool.execute(request(other, None), context()).await.is_err());
    }

    #[tokio::test]
    async fn actor_comparison_collects_owner_and_missing_controls() {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut socket, _) = listener.accept().await.unwrap();
                // Read the HTTP header boundary, not an arbitrary fixed-size
                // buffer: the client waits for a response before closing.
                let bytes = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    let mut reader = tokio::io::BufReader::new((&mut socket).take(4096));
                    let mut bytes = Vec::new();
                    loop {
                        let read = reader.read_until(b'\n', &mut bytes).await.unwrap();
                        assert!(read > 0, "truncated or oversized fixture request");
                        if bytes.ends_with(b"\r\n\r\n") {
                            break bytes;
                        }
                    }
                })
                .await
                .expect("fixture request headers timed out");
                let request = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
                let (status, body) = if request.starts_with("get /missing ") {
                    ("404 Not Found", "missing")
                } else if request.contains("cookie: sid=owner") {
                    ("200 OK", "owned-fixture-marker")
                } else {
                    ("403 Forbidden", "denied")
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let tool = HttpFlowTool::new();
        for (actor, cookie) in [("actor-a", "tester"), ("actor-b", "owner")] {
            tool.get_session_cookies("comparison-fixture", actor, &base)
                .await
                .unwrap()
                .write()
                .await
                .insert("sid".into(), cookie.into());
        }
        let ctx = ToolContext {
            session_id: "comparison-fixture".into(),
            message_id: "m".into(),
            tool_call_id: "c".into(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: super::super::ToolExecutionMode::Direct,
        };
        let result = tool.execute(json!({"action":"compare_actors", "url":format!("{base}/object"), "missing_url":format!("{base}/missing"), "actor_a":"actor-a", "actor_b":"actor-b", "marker":"owned-fixture-marker"}), ctx).await.unwrap();
        let data: Value = serde_json::from_str(&result.output).unwrap();
        assert_eq!(data["complete"], true);
        assert_eq!(data["observations"][0]["status"], 403);
        assert_eq!(data["observations"][1]["status"], 200);
        assert_eq!(data["observations"][1]["marker_present"], true);
        assert_eq!(data["observations"][2]["status"], 404);
        assert!(!result.output.contains("sid=owner"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn actor_comparison_rejects_unestablished_and_cross_origin_controls() {
        let tool = HttpFlowTool::new();
        let context = || ToolContext {
            session_id: "comparison-invalid".into(),
            message_id: "m".into(),
            tool_call_id: "c".into(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: super::super::ToolExecutionMode::Direct,
        };
        let base = json!({"action":"compare_actors", "url":"https://one.example/object", "missing_url":"https://one.example/missing", "actor_a":"a", "actor_b":"b"});
        assert!(
            tool.execute(base.clone(), context())
                .await
                .unwrap_err()
                .to_string()
                .contains("no established")
        );
        let mut cross = base.clone();
        cross["missing_url"] = json!("https://other.example/missing");
        assert!(
            tool.execute(cross, context())
                .await
                .unwrap_err()
                .to_string()
                .contains("same origin")
        );
        let mut duplicate = base;
        duplicate["actor_b"] = json!("a");
        assert!(
            tool.execute(duplicate, context())
                .await
                .unwrap_err()
                .to_string()
                .contains("distinct")
        );
    }

    #[tokio::test]
    async fn actor_comparison_checks_missing_control_scope_before_sending() {
        let session = "comparison-scope-fixture";
        let policy = crate::alphacode_security_core::scope_gate::ScopePolicy::from_lists(
            &["https://fixture.example/allowed".to_string()],
            &[],
            true,
            &[],
            1,
            1,
        );
        super::super::scope::set_session_scope(session, Some(policy));
        let ctx = ToolContext {
            session_id: session.into(),
            message_id: "m".into(),
            tool_call_id: "c".into(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: super::super::ToolExecutionMode::Direct,
        };
        let result = HttpFlowTool::new().execute(json!({"action":"compare_actors", "url":"https://fixture.example/allowed/object", "missing_url":"https://fixture.example/excluded/missing", "actor_a":"a", "actor_b":"b"}), ctx).await;
        super::super::scope::set_session_scope(session, None);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("scope"), "{error}");
    }

    #[tokio::test]
    async fn actor_comparison_stops_when_rate_limited() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = [0; 2048];
            let read = socket.read(&mut bytes).await.unwrap();
            assert!(read > 0, "rate-limit fixture expected a request");
            socket.write_all(b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 4\r\nConnection: close\r\n\r\nslow").await.unwrap();
            tokio::time::timeout(std::time::Duration::from_millis(300), listener.accept())
                .await
                .is_err()
        });
        let tool = HttpFlowTool::new();
        for (actor, cookie) in [("a", "one"), ("b", "two")] {
            tool.get_session_cookies("rate-fixture", actor, &base)
                .await
                .unwrap()
                .write()
                .await
                .insert("sid".into(), cookie.into());
        }
        let ctx = ToolContext {
            session_id: "rate-fixture".into(),
            message_id: "m".into(),
            tool_call_id: "c".into(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: super::super::ToolExecutionMode::Direct,
        };
        let output = tool.execute(json!({"action":"compare_actors", "url":format!("{base}/object"), "missing_url":format!("{base}/missing"), "actor_a":"a", "actor_b":"b"}), ctx).await.unwrap();
        let result: Value = serde_json::from_str(&output.output).unwrap();
        assert_eq!(result["complete"], false);
        assert_eq!(result["rate_limited"], true);
        assert_eq!(result["observations"].as_array().unwrap().len(), 1);
        assert!(
            server.await.unwrap(),
            "no further request should follow a 429"
        );
    }

    #[tokio::test]
    async fn cookie_jars_are_isolated_by_agent_session_and_origin() {
        let tool = HttpFlowTool::new();
        let first = tool
            .get_session_cookies("agent-a", "default", "https://one.example/path")
            .await
            .unwrap();
        first
            .write()
            .await
            .insert("session".into(), "owned-a".into());
        let same = tool
            .get_session_cookies("agent-a", "default", "https://one.example/other")
            .await
            .unwrap();
        let other_agent = tool
            .get_session_cookies("agent-b", "default", "https://one.example/path")
            .await
            .unwrap();
        let other_origin = tool
            .get_session_cookies("agent-a", "default", "https://two.example/path")
            .await
            .unwrap();
        assert_eq!(
            same.read().await.get("session").map(String::as_str),
            Some("owned-a")
        );
        assert!(other_agent.read().await.is_empty());
        assert!(other_origin.read().await.is_empty());
        tool.clear_session("default", "agent-a").await.unwrap();
        assert!(
            tool.get_session_cookies("agent-a", "default", "https://one.example")
                .await
                .unwrap()
                .read()
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn oversized_response_is_rejected_while_reading() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/large", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 2048];
            let _n = socket.read(&mut request).await.unwrap();
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                MAX_RESPONSE_SIZE + 1
            );
            socket.write_all(headers.as_bytes()).await.unwrap();
            let _ = socket.write_all(&vec![b'x'; MAX_RESPONSE_SIZE + 1]).await;
        });
        let tool = HttpFlowTool::new();
        let ctx = ToolContext {
            session_id: "httpflow-size-fixture".into(),
            message_id: "m".into(),
            tool_call_id: "c".into(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: super::super::ToolExecutionMode::Direct,
        };
        let error = tool.execute(json!({"url": url}), ctx).await.unwrap_err();
        assert!(error.to_string().contains("exceeds"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn csrf_fetch_uses_the_supplied_authentication_header() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/form", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 4096];
            let n = socket.read(&mut request).await.unwrap();
            let body = "<input name=\"_token\" value=\"fixture-token\">";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&request[..n]).to_ascii_lowercase()
        });
        let tool = HttpFlowTool::new();
        let ctx = ToolContext {
            session_id: "csrf-header-fixture".into(),
            message_id: "m".into(),
            tool_call_id: "c".into(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: super::super::ToolExecutionMode::Direct,
        };
        let output = tool.execute(json!({"action":"get_csrf", "url":url, "headers":{"Authorization":"Bearer fixture"}}), ctx).await.unwrap();
        assert!(output.output.contains("fixture-token"));
        assert!(
            server
                .await
                .unwrap()
                .contains("authorization: bearer fixture")
        );
    }

    #[tokio::test]
    async fn redirects_are_processed_by_the_tool_not_reqwest() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for _ in 0..3 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut data = vec![0; 4096];
                let size = socket.read(&mut data).await.unwrap();
                let request = String::from_utf8_lossy(&data[..size]).into_owned();
                let end = request.starts_with("GET /end ");
                requests.push(request);
                let response = if end {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                } else {
                    "HTTP/1.1 302 Found\r\nLocation: /end\r\nSet-Cookie: sid=owned; Path=/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                };
                socket.write_all(response.as_bytes()).await.unwrap();
            }
            requests
        });
        let tool = HttpFlowTool::new();
        let context = || ToolContext {
            session_id: "httpflow-redirect-fixture".into(),
            message_id: "m".into(),
            tool_call_id: "c".into(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: super::super::ToolExecutionMode::Direct,
        };
        let no_follow = tool
            .execute(
                json!({"url": format!("{base}/start"), "follow_redirects": false}),
                context(),
            )
            .await
            .unwrap();
        assert!(no_follow.output.starts_with("HTTP 302"));
        assert!(no_follow.output.contains("Cookie names set: sid"));
        assert!(!no_follow.output.contains("sid=owned"));
        let conflict = tool
            .execute(
                json!({"url": format!("{base}/start"), "headers":{"Cookie":"sid=explicit"}}),
                context(),
            )
            .await
            .expect_err("reject explicit cookie with stored cookies");
        assert!(conflict.to_string().contains("already has stored cookies"));
        assert!(!conflict.to_string().contains("sid=explicit"));
        let followed = tool
            .execute(
                json!({"url": format!("{base}/start"), "follow_redirects": true, "headers":{"Host":"fixture.local"}}),
                context(),
            )
            .await
            .unwrap();
        assert!(followed.output.starts_with("HTTP 200"));
        let requests = tokio::time::timeout(std::time::Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
        assert!(requests[0].starts_with("GET /start "));
        assert!(requests[1].starts_with("GET /start "));
        assert!(requests[2].starts_with("GET /end "));
        assert_eq!(
            requests[2]
                .to_ascii_lowercase()
                .matches("\r\ncookie:")
                .count(),
            1
        );
        assert!(
            requests[2]
                .to_ascii_lowercase()
                .contains("cookie: sid=owned")
        );
    }

    #[tokio::test]
    async fn cross_origin_redirect_does_not_forward_session_credentials() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let destination = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let destination_url = format!("http://{}/end", destination.local_addr().unwrap());
        let source = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let source_url = format!("http://{}/start", source.local_addr().unwrap());
        let source_task = tokio::spawn(async move {
            let (mut socket, _) = source.accept().await.unwrap();
            let mut bytes = [0; 4096];
            let _n = socket.read(&mut bytes).await.unwrap();
            let response = format!(
                "HTTP/1.1 302 Found\r\nLocation: {destination_url}\r\nSet-Cookie: sid=private; Path=/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        let destination_task = tokio::spawn(async move {
            let (mut socket, _) = destination.accept().await.unwrap();
            let mut bytes = [0; 4096];
            let n = socket.read(&mut bytes).await.unwrap();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
            String::from_utf8_lossy(&bytes[..n]).to_ascii_lowercase()
        });
        let tool = HttpFlowTool::new();
        let ctx = ToolContext {
            session_id: "httpflow-cross-origin-fixture".into(),
            message_id: "m".into(),
            tool_call_id: "c".into(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: super::super::ToolExecutionMode::Direct,
        };
        let output = tool.execute(json!({"url":source_url, "headers":{"Authorization":"Bearer controlled-test", "X-Api-Key":"controlled-key"}}), ctx).await.unwrap();
        assert!(output.output.starts_with("HTTP 200"));
        source_task.await.unwrap();
        let request = destination_task.await.unwrap();
        assert!(!request.contains("authorization:"));
        assert!(!request.contains("x-api-key:"));
        assert!(!request.contains("cookie:"));
    }

    #[test]
    fn test_is_redirect() {
        assert!(is_redirect(301));
        assert!(is_redirect(302));
        assert!(is_redirect(303));
        assert!(is_redirect(307));
        assert!(is_redirect(308));
        assert!(!is_redirect(200));
        assert!(!is_redirect(404));
    }

    #[test]
    fn test_status_text() {
        assert_eq!(status_text(200), "OK");
        assert_eq!(status_text(301), "Moved Permanently");
        assert_eq!(status_text(404), "Not Found");
    }

    #[test]
    fn test_truncate_body() {
        assert_eq!(truncate_body("hello", 10), "hello");
        assert!(truncate_body("hello world", 5).contains("truncated"));
    }

    #[test]
    fn test_parse_cookies() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "set-cookie",
            "session=abc123; Path=/; HttpOnly".parse().unwrap(),
        );
        let cookies = HttpFlowTool::parse_cookies_from_headers(&headers);
        assert_eq!(cookies.get("session"), Some(&"abc123".to_string()));
    }

    #[test]
    fn test_extract_csrf_from_input() {
        let tool = HttpFlowTool::new();
        let html = r#"<html><body>
            <form method="POST">
                <input type="hidden" name="_token" value="abc123xyz">
            </form>
        </body></html>"#;
        let token = tool.extract_csrf_token(html, None);
        assert_eq!(token.as_deref(), Some("abc123xyz"));
    }

    #[test]
    fn test_extract_csrf_from_meta() {
        let tool = HttpFlowTool::new();
        let html = r#"<html><head>
            <meta name="csrf-token" content="meta_token_456">
        </head><body></body></html>"#;
        let token = tool.extract_csrf_token(html, None);
        assert_eq!(token.as_deref(), Some("meta_token_456"));
    }
}

#[cfg(test)]
mod forwarded_header_lab_tests {
    use super::{HttpFlowTool, Tool, ToolContext};
    use serde_json::json;
    use std::collections::HashMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn forwarded_header_variation_changes_only_a_trusting_lab_identity() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let mut counts = HashMap::new();
            let mut peers = Vec::new();
            for _ in 0..4 {
                let (mut socket, peer) = listener.accept().await.unwrap();
                peers.push(peer.ip());
                let mut request = Vec::new();
                while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                    let mut bytes = [0; 1024];
                    let n = socket.read(&mut bytes).await.unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&bytes[..n]);
                    assert!(request.len() < 4096);
                }
                let request = String::from_utf8(request).unwrap().to_ascii_lowercase();
                let path = request.split_whitespace().nth(1).unwrap();
                let forwarded = request
                    .lines()
                    .find_map(|line| line.strip_prefix("x-forwarded-for:"))
                    .unwrap()
                    .trim();
                // Intentionally vulnerable fixture: only this route trusts an
                // unvalidated client-supplied forwarding header.
                let identity = if path == "/trusting" {
                    forwarded.to_string()
                } else {
                    peer.ip().to_string()
                };
                let count = counts.entry((path.to_string(), identity)).or_insert(0);
                *count += 1;
                let status = if *count == 1 {
                    "200 OK"
                } else {
                    "429 Too Many Requests"
                };
                socket
                    .write_all(
                        format!(
                            "HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
            }
            assert!(peers.iter().all(|ip| *ip == peers[0]));
            assert!(peers[0].is_loopback());
        });
        let session = "forwarded-header-local-lab";
        let policy = crate::alphacode_security_core::scope_gate::ScopePolicy::from_lists(
            std::slice::from_ref(&base),
            &[],
            true,
            &[],
            1,
            1,
        );
        super::super::scope::set_session_scope(session, Some(policy));
        let tool = HttpFlowTool::new();
        for (path, header, status) in [
            ("safe", "198.51.100.1", 200),
            ("safe", "198.51.100.2", 429),
            ("trusting", "198.51.100.1", 200),
            ("trusting", "198.51.100.2", 200),
        ] {
            let context = ToolContext {
                session_id: session.into(),
                message_id: "m".into(),
                tool_call_id: "lab".into(),
                working_dir: None,
                stdin_request_tx: None,
                graceful_shutdown_signal: None,
                execution_mode: super::super::ToolExecutionMode::Direct,
            };
            let output = tool.execute(json!({"url": format!("{base}/{path}"), "headers": {"X-Forwarded-For": header}}), context).await.unwrap();
            assert!(
                output.output.starts_with(&format!("HTTP {status}")),
                "{}",
                output.output
            );
        }
        super::super::scope::set_session_scope(session, None);
        tokio::time::timeout(std::time::Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
    }
}
