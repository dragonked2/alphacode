//! `recon_js`: fetch client bundles and inventory what they reveal, in one call.
//!
//! ## Why this is a tool and not advice
//!
//! The `recon-js` skill told the model to run `grep -oE` over bundles. Five
//! hand-written character classes later, the hunt had spent ~10k tokens, hung two
//! commands, and still did not have the endpoint list — because grep on minified
//! JavaScript is not analysis. Each broken pattern returned *nothing*, and nothing
//! is indistinguishable from "the bundle has no endpoints".
//!
//! The two costs this addresses:
//!
//! * **Pattern authorship.** There is no pattern to write. The lexer in
//!   [`crate::alphacode_security_core::js_lexer`] understands comments, regex
//!   literals and template substitutions, so string contents are exact.
//! * **Chunk discovery.** An SPA ships an entry bundle plus lazy chunks, and the
//!   endpoint that matters is usually in a chunk. Passing `follow_chunks` walks
//!   the chunk references the entry bundle names, so one call covers the bundle
//!   set instead of one call per guessed filename.
//!
//! ## What it will not do
//!
//! It does not resolve JavaScript. A route assembled at runtime from variables is
//! reported as a placeholder prefix (`/v1/items/`) and its identifiers, never as a
//! concrete path that looks fetchable. Every finding here is a *lead*: the
//! inventory says which paths the client code mentions, not which ones exist.

use super::{Tool, ToolContext, ToolOutput};
use crate::alphacode_security_core::js_lexer;
use crate::alphacode_security_core::js_mine::{self, BundleInventory};
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::time::Duration;

/// Cap on a single bundle. Minified bundles reach a few MB; beyond this the
/// inventory is not worth the memory or the time.
const MAX_BUNDLE_BYTES: usize = 8 * 1024 * 1024;
/// Cap on chunks followed from one entry bundle, so `follow_chunks` on a large
/// application cannot turn one call into a hundred.
const MAX_CHUNKS: usize = 24;
const DEFAULT_TIMEOUT_SECS: u64 = 30;

pub struct ReconJsTool;

#[async_trait]
impl Tool for ReconJsTool {
    fn name(&self) -> &str {
        "recon_js"
    }

    fn description(&self) -> &str {
        "Inventory a client JavaScript bundle: API paths, absolute hosts, query \
         parameters, feature flags and state-changing verbs, extracted by a real \
         lexer (comments, regex literals and template substitutions handled \
         correctly). Use on any SPA before generic endpoint wordlists. Set \
         follow_chunks to also analyze the chunk files the entry bundle references. \
         Results are leads, not verified routes."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["url"],
            "properties": {
                "intent": super::intent_schema_property(),
                "url": {
                    "type": "string",
                    "description": "Bundle URL (.js), or a page URL when follow_chunks is true and the page's script tags should be resolved."
                },
                "follow_chunks": {
                    "type": "boolean",
                    "description": "Also fetch and analyze chunk bundles referenced by the entry bundle's script tags and chunk map. Default: false."
                },
                "includes": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Only report inventory entries containing one of these substrings (case-insensitive). Use to focus on one API prefix."
                },
                "timeout": {
                    "type": "integer",
                    "description": "Per-request timeout in seconds. Default: 30."
                }
            }
        })
    }

    fn execution_class(&self, _input: &Value) -> super::ToolExecutionClass {
        // Network reads with no shared mutation.
        super::ToolExecutionClass::ReadOnly
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let url = super::coerce_url_arg(&input, "recon_js")?;
        // Accept `true`, `"true"` and `1`: providers coerce tool arguments to
        // strings often enough that rejecting the string form costs turns.
        let follow_chunks = match input.get("follow_chunks") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(flag)) => *flag,
            Some(Value::Number(number)) => number.as_u64().is_some_and(|n| n != 0),
            Some(Value::String(text)) => matches!(
                text.trim().to_ascii_lowercase().as_str(),
                "true" | "1" | "yes" | "on"
            ),
            Some(other) => {
                anyhow::bail!("follow_chunks must be a boolean, got {}", other);
            }
        };
        let includes: Vec<String> = input
            .get("includes")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|value| value.trim().to_ascii_lowercase())
                    .filter(|value| !value.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let timeout = input
            .get("timeout")
            .and_then(|value| {
                value
                    .as_u64()
                    .or_else(|| value.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
            })
            .filter(|secs| *secs > 0)
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .min(120);

        // The same SSRF guard the fetch tools use, so a bundle URL cannot reach
        // loopback or a metadata service that a page fetch could not.
        let allow_loopback = super::scope::is_user_directed(&ctx.session_id, &url);
        let start = super::webfetch::guard_target_with_policy(&url, allow_loopback).await?;

        let client = bundle_client()?;
        let mut fetched: Vec<(String, String)> = Vec::new();
        let mut failed: Vec<(String, String)> = Vec::new();
        let mut inventory = BundleInventory::default();
        let mut truncated_constructs = 0usize;

        let entry = fetch_text(&client, &start, timeout).await;
        let (entry_url, entry_body) = match entry {
            Ok(pair) => pair,
            Err(error) => {
                return Err(anyhow::anyhow!(
                    "recon_js could not fetch {start}: {error:#}. A transport failure is not \
                     evidence that the bundle is absent."
                ));
            }
        };
        // A page URL returns HTML: lexing it as JavaScript would produce garbage
        // strings from markup, so it is only used to discover script sources.
        let starts_as_document = looks_like_html(&entry_body);
        let mut queue: Vec<String> = Vec::new();

        if starts_as_document {
            queue.extend(script_sources(&entry_body, &entry_url));
        } else {
            let lexed = js_lexer::lex(&entry_body);
            truncated_constructs += lexed.unterminated;
            let mined = mine_lexed(&lexed);
            merge(&mut inventory, mined.clone());
            fetched.push((entry_url.clone(), entry_body.clone()));
            if follow_chunks {
                queue.extend(chunk_references(&mined, &entry_url));
            }
        }

        // Breadth-first over at most MAX_CHUNKS, deduplicated by absolute URL.
        let mut seen: BTreeSet<String> = BTreeSet::new();
        seen.insert(entry_url.clone());
        let mut index = 0usize;
        while index < queue.len() && fetched.len() < MAX_CHUNKS {
            let reference = queue[index].clone();
            index += 1;
            let absolute = match resolve_reference(&entry_url, &reference) {
                Some(url) => url,
                None => continue,
            };
            if !seen.insert(absolute.clone()) {
                continue;
            }
            // Chunk URLs are still egress: re-check each one rather than trusting
            // the entry bundle's origin.
            let Ok(guarded) =
                super::webfetch::guard_target_with_policy(&absolute, allow_loopback).await
            else {
                failed.push((absolute, "refused by the target guard".to_string()));
                continue;
            };
            match fetch_text(&client, &guarded, timeout).await {
                Ok((final_url, body)) => {
                    if looks_like_html(&body) {
                        // A chunk URL that returns the app shell was rewritten or
                        // is a 404 page; not a bundle.
                        failed.push((final_url, "returned HTML, not JavaScript".to_string()));
                        continue;
                    }
                    let lexed = js_lexer::lex(&body);
                    truncated_constructs += lexed.unterminated;
                    let mined = mine_lexed(&lexed);
                    merge(&mut inventory, mined.clone());
                    if follow_chunks {
                        queue.extend(chunk_references(&mined, &final_url));
                    }
                    fetched.push((final_url, body));
                }
                Err(error) => failed.push((guarded, format!("{error:#}"))),
            }
        }
        inventory.unterminated += truncated_constructs;
        // The per-call truncation total is already folded into `unterminated`
        // above; drop the duplicate local so the count is reported once.
        let _ = truncated_constructs;

        let filtered = apply_includes(&inventory, &includes);
        let rendered = render_inventory(&filtered, &fetched, &failed, &includes, &entry_url);

        Ok(
            ToolOutput::new(rendered)
                .with_title(format!("recon_js: {}", inventory.summary()))
                .with_metadata(json!({
                    "url": entry_url,
                    "bundles_analyzed": fetched.len(),
                    "bundles_failed": failed.len(),
                    "endpoints": filtered.endpoints.iter().cloned().collect::<Vec<_>>(),
                    "hosts": filtered.hosts.iter().cloned().collect::<Vec<_>>(),
                    "parameters": filtered.parameters.iter().cloned().collect::<Vec<_>>(),
                    "feature_flags": filtered.feature_flags.iter().cloned().collect::<Vec<_>>(),
                    "state_bearing_verbs": filtered.state_bearing_verbs.iter().cloned().collect::<Vec<_>>(),
                    "placeholder_routes": filtered.placeholder_routes.iter().cloned().collect::<Vec<_>>(),
                    "unterminated_constructs": filtered.unterminated,
                })),
        )
    }
}

fn bundle_client() -> Result<reqwest::Client> {
    use std::sync::OnceLock;
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    let client = reqwest::Client::builder()
        .user_agent(crate::alphacode_provider_core::ALPHACODE_USER_AGENT)
        // Redirects are followed by the caller-visible guard, not silently:
        // a bundle URL that 302s to metadata is the same SSRF the fetch tools
        // already defend against.
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .pool_idle_timeout(Duration::from_secs(60))
        .build()
        .map_err(|error| anyhow::anyhow!("recon_js could not build its HTTP client: {error}"))?;
    let _ = CLIENT.set(client.clone());
    Ok(client)
}

/// Fetch one bundle as text, following up to a few redirects with the guard
/// re-applied at every hop.
async fn fetch_text(
    client: &reqwest::Client,
    url: &str,
    timeout_secs: u64,
) -> Result<(String, String)> {
    const MAX_HOPS: usize = 4;
    let mut current = url.to_string();
    for _ in 0..=MAX_HOPS {
        let response = client
            .get(&current)
            .timeout(Duration::from_secs(timeout_secs))
            .send()
            .await
            .map_err(|error| anyhow::anyhow!("request failed: {error}"))?;
        let status = response.status();
        if status.is_redirection() {
            let Some(location) = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|value| value.to_str().ok())
            else {
                anyhow::bail!("HTTP {status} redirect without a Location header");
            };
            let next = resolve_reference(&current, location)
                .ok_or_else(|| anyhow::anyhow!("redirect target `{location}` is not a URL"))?;
            // Re-guard the hop: the first URL being in scope does not make its
            // redirect target in scope.
            current =
                super::webfetch::guard_target_with_policy(&next, scope_loopback(&current)).await?;
            continue;
        }
        let final_url = response.url().to_string();
        if !status.is_success() {
            anyhow::bail!("HTTP {status} for {final_url}");
        }
        if let Some(length) = response.content_length()
            && length as usize > MAX_BUNDLE_BYTES
        {
            anyhow::bail!(
                "bundle is {length} bytes, over the {} byte cap; fetch it with webfetch instead",
                MAX_BUNDLE_BYTES
            );
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|error| anyhow::anyhow!("could not read the body: {error}"))?;
        if bytes.len() > MAX_BUNDLE_BYTES {
            anyhow::bail!(
                "bundle exceeds the {} byte cap; fetch it with webfetch instead",
                MAX_BUNDLE_BYTES
            );
        }
        let body = String::from_utf8_lossy(&bytes).into_owned();
        return Ok((final_url, body));
    }
    anyhow::bail!("more than {MAX_HOPS} redirects")
}

/// Loopback permission for a redirect hop, derived from the already-guarded URL.
///
/// A loopback bundle URL is only reachable when the operator declared it, so the
/// hop inherits exactly that condition instead of re-deriving it from a session
/// the helper does not have.
fn scope_loopback(guarded_url: &str) -> bool {
    matches!(
        url::Url::parse(guarded_url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_string))
            .as_deref(),
        Some("localhost") | Some("127.0.0.1") | Some("::1")
    )
}

/// Whether a body is an HTML document rather than a script.
fn looks_like_html(body: &str) -> bool {
    let head: String = body
        .chars()
        .take(2048)
        .collect::<String>()
        .to_ascii_lowercase();
    head.contains("<!doctype html") || head.contains("<html") || head.contains("<head")
}

/// Absolute script `src` values from an HTML document.
fn script_sources(html: &str, base: &str) -> Vec<String> {
    let lexed = js_lexer::lex(html);
    let mut sources = Vec::new();
    let mut pending_src = false;
    for token in &lexed.tokens {
        match token {
            js_lexer::Token::Ident { value } if value.eq_ignore_ascii_case("src") => {
                pending_src = true;
            }
            js_lexer::Token::Str { value, .. } if pending_src => {
                if (value.ends_with(".js") || value.contains(".js?"))
                    && let Some(absolute) = resolve_reference(base, value)
                {
                    sources.push(absolute);
                }
                pending_src = false;
            }
            js_lexer::Token::Punct { value } if value.contains('>') => pending_src = false,
            _ => {}
        }
    }
    sources
}

/// Bundle references named by a mined bundle: `.js` paths and chunk map entries.
fn chunk_references(inventory: &BundleInventory, base: &str) -> Vec<String> {
    let mut references: Vec<String> = Vec::new();
    for endpoint in &inventory.endpoints {
        if (endpoint.ends_with(".js") || endpoint.contains(".js?"))
            && let Some(absolute) = resolve_reference(base, endpoint)
        {
            references.push(absolute);
        }
    }
    // A chunk map keyed by chunk id carries hash-named bundles that are not
    // referenced as paths anywhere else.
    for placeholder in &inventory.parameters {
        if placeholder.ends_with(".js")
            && let Some(absolute) = resolve_reference(base, placeholder)
        {
            references.push(absolute);
        }
    }
    references
}

/// Resolve a reference against the bundle's own URL.
fn resolve_reference(base: &str, reference: &str) -> Option<String> {
    let trimmed = reference.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(url) = url::Url::parse(trimmed)
        && matches!(url.scheme(), "http" | "https")
    {
        return Some(url.to_string());
    }
    let base = url::Url::parse(base).ok()?;
    base.join(trimmed).ok().map(|url| url.to_string())
}

fn mine_lexed(lexed: &js_lexer::LexedBundle) -> BundleInventory {
    // Re-lexing is avoided by mining the already-lexed token stream: the source
    // is large and the tokens are the expensive part.
    let mut inventory = BundleInventory {
        unterminated: lexed.unterminated,
        ..Default::default()
    };
    for token in &lexed.tokens {
        let js_lexer::Token::Str {
            value,
            placeholders,
            ..
        } = token
        else {
            continue;
        };
        js_mine::record_string_reference(value, placeholders, &mut inventory);
    }
    inventory
}

fn merge(into: &mut BundleInventory, from: BundleInventory) {
    into.endpoints.extend(from.endpoints);
    into.hosts.extend(from.hosts);
    into.parameters.extend(from.parameters);
    into.feature_flags.extend(from.feature_flags);
    into.state_bearing_verbs.extend(from.state_bearing_verbs);
    into.placeholder_routes.extend(from.placeholder_routes);
    into.unterminated = into.unterminated.max(from.unterminated);
}

/// Apply the caller's substring filter to every reported set.
fn apply_includes(inventory: &BundleInventory, includes: &[String]) -> BundleInventory {
    if includes.is_empty() {
        return inventory.clone();
    }
    let keep = |value: &String| {
        let lower = value.to_ascii_lowercase();
        includes.iter().any(|needle| lower.contains(needle))
    };
    let mut filtered = inventory.clone();
    // Parameters, verbs and flags are short names, so filtering them by an API
    // prefix would erase them; only the route-shaped sets are filtered.
    filtered.endpoints.retain(keep);
    filtered.placeholder_routes.retain(keep);
    filtered.hosts.retain(keep);
    filtered
}

fn render_inventory(
    inventory: &BundleInventory,
    fetched: &[(String, String)],
    failed: &[(String, String)],
    includes: &[String],
    entry_url: &str,
) -> String {
    let mut out = String::new();
    out.push_str(&format!("Entry: {entry_url}\n"));
    out.push_str(&format!("Bundles analyzed: {}\n", fetched.len()));
    for (url, body) in fetched {
        out.push_str(&format!(
            "  - {url} ({:.1}KB)\n",
            body.len() as f64 / 1024.0
        ));
    }
    if !failed.is_empty() {
        out.push_str(&format!("Bundles not analyzed: {}\n", failed.len()));
        for (url, reason) in failed {
            out.push_str(&format!("  - {url}: {reason}\n"));
        }
    }
    if !includes.is_empty() {
        out.push_str(&format!(
            "Filtered to entries containing: {}\n",
            includes.join(", ")
        ));
    }
    if inventory.unterminated > 0 {
        out.push_str(&format!(
            "WARNING: {} unterminated construct(s) — the bundle was truncated and this \
             inventory is incomplete.\n",
            inventory.unterminated
        ));
    }
    if inventory.is_empty() {
        out.push_str(
            "\nNo endpoints, hosts or parameters were found. That is a completed analysis of \
             these bundles, not proof the API surface is empty: check that the entry URL is a \
             script and not the app shell, and set follow_chunks to walk the chunk set.\n",
        );
        return out;
    }

    let section = |out: &mut String, title: &str, header: &str, values: &BTreeSet<String>| {
        if values.is_empty() {
            return;
        }
        out.push_str(&format!("\n## {title} ({})\n", values.len()));
        out.push_str(header);
        out.push('\n');
        for value in values {
            out.push_str("- ");
            out.push_str(value);
            out.push('\n');
        }
    };
    section(
        &mut out,
        "Endpoints",
        "Paths the client code references. Probe these before any wordlist.",
        &inventory.endpoints,
    );
    if !inventory.placeholder_routes.is_empty() {
        section(
            &mut out,
            "Route shapes (built at runtime)",
            "Literal prefixes whose remaining segment is computed. These are route shapes, \
             not fetchable paths; the parameters section names what fills them.",
            &inventory.placeholder_routes,
        );
    }
    section(
        &mut out,
        "Hosts",
        "Absolute hosts referenced.",
        &inventory.hosts,
    );
    section(
        &mut out,
        "Parameters",
        "Query/body parameter names seen.",
        &inventory.parameters,
    );
    section(
        &mut out,
        "State-changing verbs",
        "Paths that mutate state: authorization mistakes here persist.",
        &inventory.state_bearing_verbs,
    );
    section(
        &mut out,
        "Feature flags",
        "Server behavior gated from the client.",
        &inventory.feature_flags,
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_sources_are_extracted_from_a_document() {
        let html = r#"<html><head><script src="/static/main.js"></script>
            <script src="https://cdn.example/chunk-1.js"></script>
            <script>var inline = 1;</script></head></html>"#;
        let sources = script_sources(html, "https://app.example/page");
        assert_eq!(
            sources,
            vec![
                "https://app.example/static/main.js".to_string(),
                "https://cdn.example/chunk-1.js".to_string(),
            ]
        );
    }

    #[test]
    fn relative_references_resolve_against_the_bundle_url() {
        assert_eq!(
            resolve_reference("https://app.example/static/main.js", "chunk-2.js").as_deref(),
            Some("https://app.example/static/chunk-2.js")
        );
        assert_eq!(
            resolve_reference("https://app.example/static/main.js", "/abs/chunk.js").as_deref(),
            Some("https://app.example/abs/chunk.js")
        );
        assert_eq!(
            resolve_reference("https://app.example/x.js", "https://other.test/y.js").as_deref(),
            Some("https://other.test/y.js")
        );
        assert_eq!(resolve_reference("not a url", "chunk.js"), None);
    }

    #[test]
    fn an_html_body_is_not_lexed_as_javascript() {
        assert!(looks_like_html("<!DOCTYPE html><html><body></body></html>"));
        assert!(looks_like_html("  <html lang='en'>"));
        assert!(!looks_like_html("const x = 1; fetch('/api/x');"));
    }

    #[test]
    fn mining_a_lexed_bundle_reports_paths_and_shape_separately() {
        let lexed = js_lexer::lex(
            "fetch('/api/v1/items'); const u = `${B}/api/v1/items/${id}`; f='feature_new';",
        );
        let inventory = mine_lexed(&lexed);
        assert!(inventory.endpoints.contains("/api/v1/items"));
        assert!(inventory.placeholder_routes.contains("/api/v1/items/"));
        assert!(inventory.feature_flags.contains("feature_new"));
        assert!(inventory.parameters.contains("id"));
    }

    #[test]
    fn merge_unions_every_set() {
        let a = BundleInventory {
            endpoints: ["/a".to_string()].into_iter().collect(),
            unterminated: 1,
            ..Default::default()
        };
        let b = BundleInventory {
            endpoints: ["/b".to_string()].into_iter().collect(),
            hosts: ["h".to_string()].into_iter().collect(),
            unterminated: 0,
            ..Default::default()
        };
        let mut into = a.clone();
        merge(&mut into, b);
        assert!(into.endpoints.contains("/a"));
        assert!(into.endpoints.contains("/b"));
        assert!(into.hosts.contains("h"));
        assert_eq!(
            into.unterminated, 1,
            "truncation must not be lost in a merge"
        );
    }

    #[test]
    fn includes_filter_routes_but_keep_short_names() {
        let inventory = BundleInventory {
            endpoints: ["/api/v1/a".to_string(), "/other/b".to_string()]
                .into_iter()
                .collect(),
            parameters: ["id".to_string()].into_iter().collect(),
            state_bearing_verbs: ["reset".to_string()].into_iter().collect(),
            ..Default::default()
        };
        let filtered = apply_includes(&inventory, &["/api/".to_string()]);
        assert_eq!(filtered.endpoints.len(), 1);
        assert!(filtered.endpoints.contains("/api/v1/a"));
        assert_eq!(
            filtered.parameters.len(),
            1,
            "short names survive filtering"
        );
        assert_eq!(filtered.state_bearing_verbs.len(), 1);
    }

    #[test]
    fn empty_result_is_rendered_as_a_completed_analysis_not_a_negative_claim() {
        let text = render_inventory(
            &BundleInventory::default(),
            &[("https://a.test/x.js".to_string(), String::new())],
            &[],
            &[],
            "https://a.test/x.js",
        );
        assert!(
            text.contains("not proof the API surface is empty"),
            "{text}"
        );
        assert!(text.contains("follow_chunks"), "{text}");
    }

    #[test]
    fn truncation_is_surfaced_in_the_rendered_output() {
        let inventory = BundleInventory {
            endpoints: ["/api/x".to_string()].into_iter().collect(),
            unterminated: 2,
            ..Default::default()
        };
        let text = render_inventory(
            &inventory,
            &[("u".to_string(), String::new())],
            &[],
            &[],
            "u",
        );
        assert!(text.contains("incomplete"), "{text}");
    }
}
