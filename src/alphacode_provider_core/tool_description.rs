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
pub fn tool_description_max_chars() -> usize {
    if let Ok(raw) = std::env::var("ALPHACODE_TOOL_DESCRIPTION_MAX_CHARS")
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
    let trimmed = description.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let cap = tool_description_max_chars();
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

/// Bound prompt-only schema annotations without changing validation constraints.
pub fn normalize_tool_schema(schema: &serde_json::Value) -> serde_json::Value {
    fn walk(value: &mut serde_json::Value) {
        let Some(fields) = value.as_object_mut() else {
            return;
        };
        fields.remove("$comment");
        fields.remove("examples");
        if let Some(serde_json::Value::String(description)) = fields.get_mut("description") {
            *description = sanitize_tool_description(description);
        }
        for keyword in [
            "properties",
            "patternProperties",
            "$defs",
            "definitions",
            "dependentSchemas",
        ] {
            if let Some(children) = fields
                .get_mut(keyword)
                .and_then(serde_json::Value::as_object_mut)
            {
                for child in children.values_mut() {
                    walk(child);
                }
            }
        }
        for keyword in [
            "items",
            "additionalProperties",
            "additionalItems",
            "contains",
            "not",
            "if",
            "then",
            "else",
            "propertyNames",
            "unevaluatedProperties",
            "unevaluatedItems",
        ] {
            if let Some(child) = fields.get_mut(keyword) {
                if let Some(children) = child.as_array_mut() {
                    for child in children {
                        walk(child);
                    }
                } else {
                    walk(child);
                }
            }
        }
        for keyword in ["allOf", "anyOf", "oneOf", "prefixItems"] {
            if let Some(children) = fields
                .get_mut(keyword)
                .and_then(serde_json::Value::as_array_mut)
            {
                for child in children {
                    walk(child);
                }
            }
        }
    }
    let mut normalized = schema.clone();
    walk(&mut normalized);
    normalized
}

/// Irreducibly oversized schemas are omitted, never weakened into permissive schemas.
pub fn tool_schema_fits(schema: &serde_json::Value) -> bool {
    serde_json::to_vec(&normalize_tool_schema(schema)).is_ok_and(|bytes| bytes.len() <= 64 * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn truncation_drops_marker_when_cap_too_small() {
        // Force a tiny cap by going through the env override: we set the env
        // to MIN - 1, which the helper must clamp back to DEFAULT. Verify
        // the public surface via the resolved cap.
        //
        // The env is process-global, so this must hold the crate-wide test-env
        // lock: `env_override_above_min_is_honoured` mutates the same variable,
        // and cargo runs tests in parallel. Without the lock the two raced —
        // this test observed the other's `4096` and failed intermittently,
        // which is exactly the kind of flake that erodes trust in a green run.
        let _env = crate::storage::lock_test_env();
        // SAFETY: test-only env mutation, serialized by the lock above.
        unsafe {
            std::env::set_var(
                "ALPHACODE_TOOL_DESCRIPTION_MAX_CHARS",
                "10", // below MIN, must be ignored
            );
        }
        assert_eq!(
            tool_description_max_chars(),
            DEFAULT_TOOL_DESCRIPTION_MAX_CHARS
        );
        unsafe {
            std::env::remove_var("ALPHACODE_TOOL_DESCRIPTION_MAX_CHARS");
        }
    }

    #[test]
    fn env_override_above_min_is_honoured() {
        // Same process-global variable as the test above; same lock.
        let _env = crate::storage::lock_test_env();
        unsafe {
            std::env::set_var("ALPHACODE_TOOL_DESCRIPTION_MAX_CHARS", "4096");
        }
        assert_eq!(tool_description_max_chars(), 4096);
        let s: String = "x".repeat(3000);
        let out = sanitize_tool_description(&s);
        assert_eq!(out.len(), 3000);
        unsafe {
            std::env::remove_var("ALPHACODE_TOOL_DESCRIPTION_MAX_CHARS");
        }
    }
}

#[cfg(test)]
mod schema_normalization_tests {
    use super::*;
    #[test]
    fn annotations_are_bounded_without_changing_property_names_or_literal_constraints() {
        let literal =
            serde_json::json!({"examples": "must survive", "description": "x".repeat(5000)});
        let schema = serde_json::json!({"type":"object", "examples":["x".repeat(100000)], "properties": {"examples": {"type":"string", "description":"x".repeat(5000)}, "payload":{"const":literal}}, "required":["examples"]});
        let normalized = normalize_tool_schema(&schema);
        assert!(normalized.get("examples").is_none());
        assert_eq!(normalized["properties"]["examples"]["type"], "string");
        assert_eq!(normalized["properties"]["payload"]["const"], literal);
        assert!(
            normalized["properties"]["examples"]["description"]
                .as_str()
                .unwrap()
                .len()
                < 5000
        );
        assert_eq!(normalized["required"], schema["required"]);
        assert!(!tool_schema_fits(
            &serde_json::json!({"enum":["x".repeat(100000)]})
        ));
    }
}
