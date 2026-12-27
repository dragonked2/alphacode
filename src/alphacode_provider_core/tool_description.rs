//! Helpers to keep `tools[].function.description` within strict
//! OpenAI-compatible providers' hard character cap.
//!
//! Strict OpenAI-compatible gateways (OpenAI itself, Experiential Labs,
//! OpenCode Zen strict mode, LM Studio strict, ...) reject the whole chat
//! request with HTTP 400 when any `tools[N].function.description` exceeds
//! their character limit. OpenAI's documented cap is 1024 characters; many
//! third-party gateways sit at 1024 too. The swarm tool's prompt-routing
//! description has historically inlined the full user-tunable
//! `swarm-prompt.md` (~16 KB / 4k tokens), so without this cap a single
//! over-long tool bricked the whole session.
//!
//! This module provides the canonical [`sanitize_tool_description`] helper
//! that every OpenAI-compatible provider path should call before putting a
//! tool description on the wire. The cap is overridable via
//! `ALPHACODE_TOOL_DESCRIPTION_MAX_CHARS` (and, when added to the
//! `ProviderConfig`, `[provider] tool_description_max_chars`); the override
//! can only raise the cap above [`MIN_TOOL_DESCRIPTION_MAX_CHARS`] so a
//! misconfigured env var cannot silently strip descriptions to a useless
//! prefix.
//!
//! This is a *safety net*, not a feature. Tool authors should keep their
//! descriptions short; this helper exists so a single 16 KB outlier cannot
//! lock the user out of every tool call.

/// Default hard cap on `tools[].function.description` characters emitted by
/// OpenAI-compatible providers. Matches OpenAI's documented 1024-character
/// limit; most strict OpenAI-compatible gateways use the same number.
pub const DEFAULT_TOOL_DESCRIPTION_MAX_CHARS: usize = 1024;

/// Minimum cap a user override may set. Below this the helper falls back to
/// [`DEFAULT_TOOL_DESCRIPTION_MAX_CHARS`]; the goal is to keep the safety net
/// intact, not to provide a "strip my tool description to nothing" knob.
pub const MIN_TOOL_DESCRIPTION_MAX_CHARS: usize = 256;

/// Marker appended (with an ellipsis) when a tool description is truncated to
/// fit the active cap. Explicitly tells the model the description was
/// shortened so it doesn't try to read across the boundary.
const TOOL_DESCRIPTION_TRUNCATION_MARKER: &str =
    "\n\n[description shortened to configured limit; see tool schema for parameters]";

/// Resolve the active tool-description cap, honouring the env override.
///
/// Cached in a `OnceLock`: this runs per tool description per provider
/// iteration (~100+ env reads + allocations per iteration across the
/// adapters), and the override is process configuration, not something
/// that changes mid-session.
pub fn tool_description_max_chars() -> usize {
    static CAP: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CAP.get_or_init(|| {
        resolve_tool_description_max_chars(
            std::env::var("ALPHACODE_TOOL_DESCRIPTION_MAX_CHARS")
                .ok()
                .as_deref(),
        )
    })
}

/// Pure cap resolution from the raw override value, split out so the
/// override rules are testable without mutating process env — the cached
/// [`tool_description_max_chars`] reads the env exactly once, so a test
/// that sets the variable after any earlier call observes the stale
/// cached value and flakes depending on test order.
fn resolve_tool_description_max_chars(raw_override: Option<&str>) -> usize {
    if let Some(raw) = raw_override
        && let Ok(parsed) = raw.trim().parse::<usize>()
        && parsed >= MIN_TOOL_DESCRIPTION_MAX_CHARS
    {
        return parsed;
    }
    DEFAULT_TOOL_DESCRIPTION_MAX_CHARS
}

/// Truncate and normalize a tool description to the provider's hard cap.
///
/// Behaviour:
/// * Strings already at or under the cap are returned unchanged (after
///   trimming outer whitespace).
/// * Longer strings are truncated on a UTF-8 char boundary, with a
///   [`TOOL_DESCRIPTION_TRUNCATION_MARKER`] appended so the model knows the
///   description was clipped. The marker is included *inside* the cap, not
///   on top of it.
/// * Whitespace-only descriptions collapse to the empty string so providers
///   that reject empty `function.description` see a valid request.
///
/// The truncation marker reserves part of the cap so the final string still
/// fits. If the cap is so small the marker itself cannot fit (should not
/// happen with the [`MIN_TOOL_DESCRIPTION_MAX_CHARS`] floor, but defensive)
/// the marker is dropped and the description is hard-truncated at the cap.
pub fn sanitize_tool_description(description: &str) -> String {
    sanitize_tool_description_with_cap(description, tool_description_max_chars())
}

/// [`sanitize_tool_description`] with an explicit cap: the test seam for
/// override behaviour, since the process-wide cap is cached on first use.
fn sanitize_tool_description_with_cap(description: &str, cap: usize) -> String {
    let trimmed = description.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    // Fast path: already fits.
    if trimmed.chars().count() <= cap {
        return trimmed.to_string();
    }

    let marker = TOOL_DESCRIPTION_TRUNCATION_MARKER;
    let cap_with_marker = cap.saturating_sub(marker.chars().count());
    if cap_with_marker >= MIN_TOOL_DESCRIPTION_MAX_CHARS / 2 {
        let kept: String = trimmed
            .chars()
            .take(cap_with_marker)
            .collect::<String>()
            .trim_end()
            .to_string();
        kept + marker
    } else {
        trimmed.chars().take(cap).collect::<String>()
    }
}

/// Memoized [`sanitize_schema_descriptions`] results, keyed by the
/// schema fingerprint plus the active description cap. Adapters that
/// are not memoized at the whole-toolset level (e.g. Copilot) still
/// skip this recursive rebuild per tool per request; adapters that
/// are memoized only reach it on a toolset-cache miss. Bounded by entry count
/// and input size like every [`super::schema_memo::SchemaMemo`].
static SANITIZED_SCHEMAS: super::schema_memo::SchemaMemo<serde_json::Value> =
    super::schema_memo::SchemaMemo::new(128, 256 * 1024);

/// Normalize a tool input schema the same way as a top-level tool
/// description (N-7): every nested `description` string inside the
/// schema is passed through [`sanitize_tool_description`], so an
/// oversized schema cannot smuggle an over-cap description past a
/// strict gateway in a property, item, or nested object. Structure,
/// types, enums, and non-description strings are preserved exactly.
pub fn sanitize_schema_descriptions(schema: &serde_json::Value) -> serde_json::Value {
    let mut fingerprint =
        super::schema_memo::SchemaFingerprint::new("sanitize-schema-descriptions-v1");
    fingerprint.write_usize(tool_description_max_chars());
    fingerprint.write_value(schema);
    SANITIZED_SCHEMAS.get_or_build(&fingerprint, || {
        sanitize_schema_descriptions_uncached(schema)
    })
}

fn sanitize_schema_descriptions_uncached(schema: &serde_json::Value) -> serde_json::Value {
    match schema {
        serde_json::Value::Object(map) => serde_json::Value::Object(
            map.iter()
                .map(|(key, value)| {
                    let normalized = if key == "description" {
                        match value {
                            serde_json::Value::String(text) => {
                                serde_json::Value::String(sanitize_tool_description(text))
                            }
                            other => sanitize_schema_descriptions_uncached(other),
                        }
                    } else {
                        sanitize_schema_descriptions_uncached(value)
                    };
                    (key.clone(), normalized)
                })
                .collect(),
        ),
        serde_json::Value::Array(items) => serde_json::Value::Array(
            items
                .iter()
                .map(sanitize_schema_descriptions_uncached)
                .collect(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_descriptions_are_capped_recursively() {
        let long = "x".repeat(DEFAULT_TOOL_DESCRIPTION_MAX_CHARS + 500);
        let schema = serde_json::json!({
            "type": "object",
            "description": long,
            "properties": {
                "path": { "type": "string", "description": long },
                "mode": { "type": "string", "enum": ["fast", "slow"] }
            },
            "items": { "description": "short" }
        });
        let out = sanitize_schema_descriptions(&schema);
        let top = out["description"].as_str().unwrap();
        assert!(top.chars().count() <= DEFAULT_TOOL_DESCRIPTION_MAX_CHARS);
        let nested = out["properties"]["path"]["description"].as_str().unwrap();
        assert!(nested.chars().count() <= DEFAULT_TOOL_DESCRIPTION_MAX_CHARS);
        // Non-description content is preserved exactly.
        assert_eq!(
            out["properties"]["mode"]["enum"],
            serde_json::json!(["fast", "slow"])
        );
        assert_eq!(out["items"]["description"], serde_json::json!("short"));
        assert_eq!(out["type"], serde_json::json!("object"));
    }

    #[test]
    fn memoized_sanitize_is_identical_and_mutation_does_not_poison() {
        let schema = serde_json::json!({
            "type": "object",
            "description": "memo probe tool",
            "properties": { "path": { "type": "string", "description": "where" } }
        });
        let first = sanitize_schema_descriptions(&schema);
        let mut mutated = sanitize_schema_descriptions(&schema);
        assert_eq!(mutated, first);
        mutated["description"] = serde_json::json!("caller scribbled here");
        // The cache stores its own copy; caller mutation cannot leak in.
        assert_eq!(sanitize_schema_descriptions(&schema), first);
        // A changed schema is a different key, never a stale hit.
        let changed = serde_json::json!({
            "type": "object",
            "description": "memo probe tool v2",
            "properties": { "path": { "type": "string", "description": "where" } }
        });
        assert_eq!(
            sanitize_schema_descriptions(&changed)["description"],
            serde_json::json!("memo probe tool v2")
        );
    }

    #[test]
    fn schema_without_descriptions_is_unchanged() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": { "n": { "type": "integer", "minimum": 0 } }
        });
        assert_eq!(sanitize_schema_descriptions(&schema), schema);
    }

    #[test]
    fn short_description_returned_unchanged_after_trim() {
        let input = "  Read a file at the given absolute path.  \n";
        let out = sanitize_tool_description(input);
        assert_eq!(out, "Read a file at the given absolute path.");
    }

    #[test]
    fn empty_after_trim_collapses_to_empty_string() {
        assert_eq!(sanitize_tool_description("   \n\t  "), "");
        assert_eq!(sanitize_tool_description(""), "");
    }

    #[test]
    fn description_at_cap_is_unchanged() {
        let s: String = "a".repeat(DEFAULT_TOOL_DESCRIPTION_MAX_CHARS);
        let out = sanitize_tool_description(&s);
        assert_eq!(out.len(), DEFAULT_TOOL_DESCRIPTION_MAX_CHARS);
        assert_eq!(out, s);
    }

    #[test]
    fn description_just_over_cap_is_truncated_with_marker() {
        let s: String = "a".repeat(DEFAULT_TOOL_DESCRIPTION_MAX_CHARS + 50);
        let out = sanitize_tool_description(&s);
        assert_eq!(out.chars().count(), DEFAULT_TOOL_DESCRIPTION_MAX_CHARS);
        assert!(
            out.ends_with(TOOL_DESCRIPTION_TRUNCATION_MARKER),
            "marker should be present, got: ...{}",
            &out[out.len() - 80..]
        );
    }

    #[test]
    fn truncation_respects_utf8_char_boundaries() {
        // Each 'é' is 2 bytes but 1 char. Building a description that ends
        // mid-multibyte-char must not panic or produce invalid UTF-8.
        let mut s = String::new();
        for _ in 0..(DEFAULT_TOOL_DESCRIPTION_MAX_CHARS + 100) {
            s.push('é');
        }
        let out = sanitize_tool_description(&s);
        // Round-trip via chars(): every char must be a valid Unicode scalar.
        let char_count = out.chars().count();
        assert!(char_count <= DEFAULT_TOOL_DESCRIPTION_MAX_CHARS);
        // No partial UTF-8 sequences.
        assert!(std::str::from_utf8(out.as_bytes()).is_ok());
    }

    #[test]
    fn override_below_min_or_invalid_falls_back_to_default() {
        // Below the floor, unparseable, and absent overrides all keep the
        // safety net at the default cap. Tested through the pure resolver:
        // the public cap is cached in a OnceLock on first use, so mutating
        // the env var in a test only works if that test happens to run
        // before every other caller — an order-dependent flake.
        for raw in [None, Some("10"), Some("255"), Some("banana"), Some("")] {
            assert_eq!(
                resolve_tool_description_max_chars(raw),
                DEFAULT_TOOL_DESCRIPTION_MAX_CHARS,
                "override {raw:?}"
            );
        }
        // The public cached cap is always a sane value regardless of which
        // test (or provider call) initialized it first.
        assert!(tool_description_max_chars() >= MIN_TOOL_DESCRIPTION_MAX_CHARS);
    }

    #[test]
    fn env_override_above_min_is_honoured() {
        assert_eq!(resolve_tool_description_max_chars(Some("4096")), 4096);
        assert_eq!(
            resolve_tool_description_max_chars(Some(" 4096 ")),
            4096,
            "surrounding whitespace is trimmed"
        );
        assert_eq!(
            resolve_tool_description_max_chars(Some("256")),
            MIN_TOOL_DESCRIPTION_MAX_CHARS,
            "the floor itself is honoured"
        );
        // And the honoured cap actually governs truncation.
        let s: String = "x".repeat(3000);
        assert_eq!(sanitize_tool_description_with_cap(&s, 4096).len(), 3000);
        let clipped = sanitize_tool_description_with_cap(&s, 512);
        assert_eq!(clipped.chars().count(), 512);
        assert!(clipped.ends_with(TOOL_DESCRIPTION_TRUNCATION_MARKER));
    }

    #[test]
    fn truncation_drops_marker_when_cap_too_small() {
        // Defensive branch: a cap too small to hold the marker plus a
        // useful prefix hard-truncates instead. Unreachable through the
        // env override (floor is MIN), exercised via the cap seam.
        let s: String = "x".repeat(500);
        let out = sanitize_tool_description_with_cap(&s, 64);
        assert_eq!(out.chars().count(), 64);
        assert!(!out.contains("description shortened"));
    }
}
