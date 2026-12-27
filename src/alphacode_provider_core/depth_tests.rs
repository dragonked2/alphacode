//! Depth tests for provider-core pure behaviour: wire sanitization, error
//! taxonomy, retry hints, stream guarding, schema conversion, reasoning
//! ladders, pricing/model-id parsing, memoization, dedup, and route picking.
//!
//! These pin observable behaviour at boundaries (exact caps, precedence
//! between classifiers, borrow-vs-owned, idempotence) that the per-module
//! suites do not already cover. Everything here is deterministic and
//! offline: no network, no sleeping on real cooldowns, no global-state
//! mutation beyond uniquely-keyed dedup slots and a unique gate origin.

use super::attempt_tracker::{retry_backoff_delay, track_attempt_output};
use super::error_classification::{
    error_evidence, is_alphacloud_bad_request, is_context_limit_error, is_model_endpoint_rejection,
    is_responses_resource_mismatch,
};
use super::error_messages::{ErrorState, classify_error};
use super::failover::{
    FailoverDecision, ProviderFailoverPrompt, ProviderHealth, classify_failover_error_message,
    parse_failover_prompt_message,
};
use super::fallback_pick::{
    FallbackPickOptions, error_looks_like_credential_failure, pick_auto_route,
    pick_next_fallback_route, pick_next_fallback_route_with_options,
};
use super::fingerprint::{stable_hash_json, stable_hash_str};
use super::model_id;
use super::openai_schema::{
    make_schema_nullable, openai_compatible_schema, schema_supports_strict, strict_normalize_schema,
};
use super::pricing::{
    anthropic_api_pricing, anthropic_api_pricing_with_tier, anthropic_oauth_pricing,
    copilot_pricing, openai_api_pricing, openai_api_pricing_with_tier, openai_oauth_pricing,
    openrouter_pricing_from_token_prices,
};
use super::reasoning::{
    canonical_reasoning_effort, next_effort_index, strongest_effort_within,
    strongest_selectable_effort,
};
use super::request_dedup;
use super::retry::{
    RetryExhausted, RetryPolicy, RetryReason, backoff_for, embedded_http_status, into_anyhow,
    is_retryable_message,
};
use super::retry_after::{
    MAX_AUTOMATIC_WAIT, MAX_RETRY_AFTER, RetryAfter, error_with_retry_after, requires_manual_retry,
    retry_after, retry_after_from_error, retry_after_seconds_from_text, retry_delay,
};
use super::schema_memo::{SchemaFingerprint, SchemaMemo};
use super::selection::{
    ActiveProvider, TaskKind, dedupe_model_routes, explicit_model_provider_prefix,
    fallback_sequence, parse_provider_hint, provider_from_model_key, provider_key, provider_label,
};
use super::transport::{is_transient_transport_error, observe_error_body_retry_after};
use super::turn_stream::{
    INCOMPLETE_STREAM, guard_stream, is_recoverable_tool_stream_error,
    tool_argument_recovery_reminder,
};
use super::wire_sanitize::{
    MAX_STREAM_TOOL_ARGUMENT_BYTES, is_wire_control_char, push_capped_tool_argument,
    sanitize_wire_string, sanitize_wire_text, sanitize_wire_value, sanitize_wire_values,
};
use super::{
    ALPHACODE_HOMEPAGE, ALPHACODE_USER_AGENT, EventStream, MAX_SSE_INCOMPLETE_BUFFER_BYTES,
    ModelRoute, RouteBillingKind, RouteCheapnessEstimate, RouteCostConfidence, RouteCostSource,
    append_sse_chunk, ensure_sse_incomplete_within_cap, http_error_body, read_body_capped_text,
    with_alphacode_brand,
};
use crate::alphacode_message_types::{Message, StreamEvent, ToolDefinition};
use futures::StreamExt as _;
use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

// ---------------------------------------------------------------------------
// Wire sanitization
// ---------------------------------------------------------------------------

#[test]
fn wire_every_c0_and_del_char_is_classified_exactly() {
    for code in 0u32..=0x1f {
        let c = char::from_u32(code).unwrap();
        let kept = matches!(c, '\t' | '\n' | '\r');
        assert_eq!(is_wire_control_char(c), !kept, "U+{code:04X}");
        let input = format!("a{c}b");
        let expected = if kept {
            input.clone()
        } else {
            "ab".to_string()
        };
        assert_eq!(sanitize_wire_text(&input), expected, "U+{code:04X}");
    }
    assert!(is_wire_control_char('\u{7f}'));
    assert_eq!(sanitize_wire_text("a\u{7f}b"), "ab");
}

#[test]
fn wire_c1_controls_are_stripped_but_neighbours_survive() {
    // char::is_control covers the whole Cc category, so U+0080..=U+009F go
    // too; the first non-control above them (NBSP) must survive.
    for code in 0x80u32..=0x9f {
        let c = char::from_u32(code).unwrap();
        assert!(is_wire_control_char(c), "U+{code:04X}");
    }
    assert!(!is_wire_control_char('\u{a0}'));
    assert!(!is_wire_control_char('~'));
    assert!(!is_wire_control_char(' '));
    assert_eq!(sanitize_wire_text("a\u{85}b\u{9f}c\u{a0}d"), "abc\u{a0}d");
}

#[test]
fn wire_unicode_format_and_joiner_chars_are_not_controls() {
    // Zero-width joiner/non-joiner, BOM, soft hyphen, line/paragraph
    // separators, combining marks, RTL text, and emoji are legitimate
    // content; stripping them would corrupt user text.
    let text = "e\u{301} \u{200d}\u{200c}\u{feff}\u{ad}\u{2028}\u{2029} مرحبا 👩\u{200d}💻";
    assert!(matches!(sanitize_wire_text(text), Cow::Borrowed(_)));
    assert_eq!(sanitize_wire_text(text), text);
}

#[test]
fn wire_clean_text_borrows_the_same_allocation() {
    let text = String::from("already clean\ttext\nwith whitespace");
    match sanitize_wire_text(&text) {
        Cow::Borrowed(borrowed) => assert!(std::ptr::eq(borrowed, text.as_str())),
        Cow::Owned(_) => panic!("clean text must not allocate"),
    }
    let dirty = "has\0nul";
    assert!(matches!(sanitize_wire_text(dirty), Cow::Owned(_)));
    assert!(matches!(sanitize_wire_text(""), Cow::Borrowed(_)));
}

#[test]
fn wire_sanitize_is_idempotent_over_a_mixed_corpus() {
    let corpus = [
        "",
        "plain",
        "\0\0\0",
        "a\0b\u{1b}[31mred\u{1b}[0m",
        "\t\r\n keep \u{7f} drop \u{85} drop",
        "héllo\0→\u{2}✓",
        "{\"k\":\"v\\u0000\"}\0",
    ];
    for input in corpus {
        let once = sanitize_wire_text(input).into_owned();
        assert!(
            matches!(sanitize_wire_text(&once), Cow::Borrowed(_)),
            "second pass must find nothing to strip in {once:?}"
        );
        assert_eq!(sanitize_wire_text(&once), once);
        assert!(!once.chars().any(is_wire_control_char));
    }
}

#[test]
fn wire_only_controls_collapse_to_empty_and_edges_trim() {
    assert_eq!(sanitize_wire_text("\0\u{1}\u{7f}\u{9f}"), "");
    assert_eq!(sanitize_wire_text("\0\0mid\0\0"), "mid");
    assert_eq!(sanitize_wire_text("\u{b}\u{c}"), "");
    // Vertical tab / form feed are C0 controls, not kept whitespace.
    assert_eq!(sanitize_wire_text("a\u{b}b\u{c}c"), "abc");
}

#[test]
fn wire_string_variant_matches_text_variant_and_keeps_clean_buffer() {
    for input in ["clean", "a\0b", "\u{1b}[0m", "tabs\tstay"] {
        let mut owned = input.to_string();
        let ptr_before = owned.as_ptr();
        sanitize_wire_string(&mut owned);
        assert_eq!(owned, sanitize_wire_text(input), "{input:?}");
        if input == "clean" {
            assert_eq!(owned.as_ptr(), ptr_before, "clean buffer untouched");
        }
    }
    let mut empty = String::new();
    sanitize_wire_string(&mut empty);
    assert!(empty.is_empty());
}

#[test]
fn wire_value_walk_reaches_deep_nesting() {
    let mut value = json!("leaf\0");
    for _ in 0..200 {
        value = json!([value]);
    }
    sanitize_wire_value(&mut value);
    let mut cursor = &value;
    for _ in 0..200 {
        cursor = &cursor[0];
    }
    assert_eq!(cursor, "leaf");

    let mut object = json!({"a\0": {"b": {"c\u{2}": "d\0"}}});
    sanitize_wire_value(&mut object);
    assert_eq!(object, json!({"a": {"b": {"c": "d"}}}));
}

#[test]
fn wire_value_scalars_and_numbers_are_untouched() {
    let mut value = json!({
        "int": -42,
        "float": 1.5,
        "big": 9007199254740993u64,
        "yes": true,
        "no": false,
        "nil": null,
        "empty_obj": {},
        "empty_arr": [],
        "empty_str": ""
    });
    let before = value.clone();
    sanitize_wire_value(&mut value);
    assert_eq!(value, before);
}

#[test]
fn wire_value_key_collision_after_sanitize_keeps_one_entry() {
    // "a\0b" and "ab" sanitize to the same key; the map must not end up
    // with a duplicate or a control-bearing key either way.
    let mut value = json!({"a\0b": 1, "ab": 2, "other": 3});
    sanitize_wire_value(&mut value);
    let object = value.as_object().unwrap();
    assert_eq!(object.len(), 2);
    assert!(matches!(object["ab"], Value::Number(_)));
    assert_eq!(object["other"], 3);
    assert!(!object.keys().any(|k| k.chars().any(is_wire_control_char)));
}

#[test]
fn wire_values_slice_sanitizes_each_and_tolerates_empty() {
    let mut values = vec![json!("a\0"), json!({"k\u{1}": ["v\u{2}"]}), json!(7)];
    sanitize_wire_values(&mut values);
    assert_eq!(values, vec![json!("a"), json!({"k": ["v"]}), json!(7)]);
    let mut none: Vec<Value> = Vec::new();
    sanitize_wire_values(&mut none);
    assert!(none.is_empty());
}

#[test]
fn wire_escaped_control_sequences_stay_literal() {
    // Six ASCII characters, not a NUL: stringified JSON arguments must
    // survive byte-identical.
    for literal in [r"\u0000", r"\u001b[31m", r"\n", r"\u007f"] {
        assert!(matches!(sanitize_wire_text(literal), Cow::Borrowed(_)));
        assert_eq!(sanitize_wire_text(literal), literal);
    }
}

#[test]
fn capped_tool_argument_accepts_exactly_the_cap() {
    let mut buffer = String::new();
    let chunk = "x".repeat(MAX_STREAM_TOOL_ARGUMENT_BYTES - 1);
    push_capped_tool_argument(&mut buffer, &chunk).unwrap();
    push_capped_tool_argument(&mut buffer, "y").unwrap();
    assert_eq!(buffer.len(), MAX_STREAM_TOOL_ARGUMENT_BYTES);
    // An empty delta at the cap is still fine.
    push_capped_tool_argument(&mut buffer, "").unwrap();
    assert_eq!(buffer.len(), MAX_STREAM_TOOL_ARGUMENT_BYTES);
}

#[test]
fn capped_tool_argument_rejects_one_byte_over_without_mutating() {
    let mut buffer = "x".repeat(MAX_STREAM_TOOL_ARGUMENT_BYTES);
    let error = push_capped_tool_argument(&mut buffer, "y").unwrap_err();
    assert_eq!(buffer.len(), MAX_STREAM_TOOL_ARGUMENT_BYTES);
    assert!(buffer.bytes().all(|b| b == b'x'), "nothing appended");
    assert!(
        error.contains(&MAX_STREAM_TOOL_ARGUMENT_BYTES.to_string()),
        "error names the cap: {error}"
    );

    let mut fresh = String::new();
    let oversized = "x".repeat(MAX_STREAM_TOOL_ARGUMENT_BYTES + 1);
    assert!(push_capped_tool_argument(&mut fresh, &oversized).is_err());
    assert!(fresh.is_empty());
}

#[test]
fn capped_tool_argument_counts_bytes_not_chars() {
    // 'é' is two bytes: it fits in exactly two remaining bytes, not one.
    let mut buffer = "x".repeat(MAX_STREAM_TOOL_ARGUMENT_BYTES - 2);
    push_capped_tool_argument(&mut buffer, "é").unwrap();
    assert_eq!(buffer.len(), MAX_STREAM_TOOL_ARGUMENT_BYTES);

    let mut tight = "x".repeat(MAX_STREAM_TOOL_ARGUMENT_BYTES - 1);
    assert!(push_capped_tool_argument(&mut tight, "é").is_err());
    assert_eq!(tight.len(), MAX_STREAM_TOOL_ARGUMENT_BYTES - 1);
}

#[test]
fn capped_tool_argument_many_small_deltas_sum_to_cap() {
    let mut buffer = String::new();
    let delta = "abcd";
    for _ in 0..(MAX_STREAM_TOOL_ARGUMENT_BYTES / delta.len()) {
        push_capped_tool_argument(&mut buffer, delta).unwrap();
    }
    assert_eq!(buffer.len(), MAX_STREAM_TOOL_ARGUMENT_BYTES);
    assert!(push_capped_tool_argument(&mut buffer, "e").is_err());
}

// ---------------------------------------------------------------------------
// Error evidence + classification taxonomy
// ---------------------------------------------------------------------------

#[test]
fn evidence_strips_every_diagnostic_prefix_case_insensitively() {
    let error = "Real Failure Here\n\
                 Hint: try compacting\n\
                 COMMON CAUSES: stuff\n\
                 Context Hint: maybe\n\
                 context_estimate: ~10 tokens\n\
                 context_window: 128000\n\
                 Context Estimate: ~10\n\
                 Context Window: 128000\n\
                 endpoint: https://example.invalid\n\
                 model: some-model\n\
                 auth: api-key\n\
                 timeout: 30s\n\
                 Second Real Line";
    assert_eq!(error_evidence(error), "real failure here\nsecond real line");
}

#[test]
fn evidence_keeps_prefix_words_that_are_not_line_prefixes() {
    // Only a diagnostic label at the start of a (trimmed) line is dropped;
    // the same words mid-sentence are evidence.
    assert_eq!(
        error_evidence("the hint: was wrong\n  model does not exist  "),
        "the hint: was wrong\nmodel does not exist"
    );
    assert_eq!(error_evidence(""), "");
    assert_eq!(error_evidence("hint: only guidance"), "");
    assert_eq!(error_evidence("  \n\n"), "\n");
}

#[test]
fn alphacloud_envelope_must_be_a_whole_line() {
    let envelope = "AlphaCloud request failed (status: 400 Bad Request).";
    assert!(is_alphacloud_bad_request(envelope));
    assert!(is_alphacloud_bad_request(&format!(
        "wrapped\n  {envelope}  \nmore"
    )));
    assert!(is_alphacloud_bad_request(&format!(
        "Upstream says: {envelope}"
    )));
    assert!(!is_alphacloud_bad_request(&format!("x {envelope}")));
    assert!(!is_alphacloud_bad_request(&format!("{envelope} extra")));
    assert!(!is_alphacloud_bad_request(
        "AlphaCloud request failed (status: 401 Unauthorized)."
    ));
    assert!(!is_alphacloud_bad_request(&envelope.to_ascii_lowercase()));
    assert!(!is_alphacloud_bad_request(""));
}

#[test]
fn model_endpoint_rejection_marker_table() {
    for marker in [
        "UnsupportedModel",
        "unsupported model for this endpoint",
        "does not support the coding plan",
        "coding plan feature unavailable",
        "model_not_found",
        "model_not_supported",
        "invalid model specified",
        "model does not exist",
    ] {
        assert!(
            is_model_endpoint_rejection(&format!("HTTP 400: {marker}")),
            "{marker}"
        );
        assert!(
            is_model_endpoint_rejection(&marker.to_ascii_uppercase()),
            "case-insensitive: {marker}"
        );
    }
    for benign in [
        "unsupported parameter: temperature",
        "model not found in local cache",
        "invalid parameter",
        "model exists",
        "rate limit exceeded",
        "",
    ] {
        assert!(!is_model_endpoint_rejection(benign), "{benign}");
    }
    // Guidance lines mentioning a marker are not evidence.
    assert!(!is_model_endpoint_rejection(
        "request failed\nCommon causes: unsupported model for this endpoint"
    ));
}

#[test]
fn resource_mismatch_needs_both_halves() {
    assert!(is_responses_resource_mismatch(
        "The requested item was created under a different resource"
    ));
    assert!(is_responses_resource_mismatch(
        "requested item: use the same resource that created the item"
    ));
    assert!(!is_responses_resource_mismatch("requested item not found"));
    assert!(!is_responses_resource_mismatch(
        "created under a different resource"
    ));
    assert!(!is_responses_resource_mismatch(
        "same resource that created the item"
    ));
    assert!(!is_responses_resource_mismatch(""));
}

#[test]
fn context_limit_explicit_codes_beat_output_and_quota_wording() {
    for code in [
        "context_length_exceeded",
        "context_window_exceeded",
        "exceed_context_size",
        "request exceeds context",
    ] {
        assert!(
            is_context_limit_error(&format!("{code}: max_tokens quota rate limit")),
            "{code} stays authoritative"
        );
    }
}

#[test]
fn context_limit_output_markers_veto_generic_wording() {
    for veto in [
        "max_tokens",
        "max_completion_tokens",
        "max_output_tokens",
        "max output tokens",
        "output token limit",
        "output length",
        "too many output tokens",
        "response too long",
        "finish_reason",
        "tokens for completion",
        "completion is capped",
        "tokens allowed",
        "tokens per minute",
        "tokens_per_minute",
        "rate limit",
        "rate_limit",
        "quota",
        "credits",
    ] {
        assert!(
            !is_context_limit_error(&format!("prompt is too long ({veto})")),
            "vetoed by {veto}"
        );
    }
}

#[test]
fn context_limit_conjunction_table() {
    for subject in ["context", "n_ctx", "input token", "prompt token"] {
        for verb in ["exceeds", "too long", "too large", "longer than"] {
            assert!(
                is_context_limit_error(&format!("{subject} count {verb} the limit")),
                "{subject} + {verb}"
            );
        }
        assert!(
            !is_context_limit_error(&format!("{subject} count is fine")),
            "{subject} alone is not an overflow"
        );
    }
    for verb_only in ["exceeds the limit", "too long", "too large"] {
        assert!(!is_context_limit_error(verb_only), "{verb_only}");
    }
    for phrase in [
        "maximum context length is 128000",
        "maximum context window exceeded",
        "too many tokens in the request",
        "prompt is too long",
        "input is too long",
        "exceeds the available context",
    ] {
        assert!(is_context_limit_error(phrase), "{phrase}");
    }
}

#[test]
fn classify_error_status_code_table() {
    // Bare statuses only classify where a predicate actually keys on them:
    // 429 is a rate limit; other statuses need message evidence.
    let table: &[(&str, Option<ErrorState>)] = &[
        ("status: 400 Bad Request", None),
        ("status: 401", None),
        ("status: 402 Payment Required", None),
        ("status: 403 Forbidden", None),
        ("status: 404 Not Found", None),
        ("status: 408 Request Timeout", None),
        ("status: 409 Conflict", None),
        ("status: 413 Payload Too Large", None),
        ("status: 422 Unprocessable Entity", None),
        ("status: 429", Some(ErrorState::RateControlLimit)),
        ("HTTP 429", Some(ErrorState::RateControlLimit)),
        ("status: 500 Internal Server Error", None),
        (
            "status: 503 Service Unavailable",
            Some(ErrorState::TemporaryLimit),
        ),
        ("status: 504 Gateway Timeout", None),
    ];
    for (error, expected) in table {
        assert_eq!(classify_error(error), *expected, "{error}");
    }
}

#[test]
fn classify_error_message_taxonomy_and_precedence() {
    for code in [
        "insufficient_quota",
        "billing_hard_limit_reached",
        "credit_balance_too_low",
        "usage_limit_reached",
    ] {
        assert_eq!(
            classify_error(&format!("error code: {code}")),
            Some(ErrorState::HardQuota),
            "{code}"
        );
    }
    // Precedence: hard quota > credential > rate limit > temporary.
    assert_eq!(
        classify_error("insufficient_quota; unauthorized; rate limit; overloaded"),
        Some(ErrorState::HardQuota)
    );
    assert_eq!(
        classify_error("unauthorized; rate limit; overloaded"),
        Some(ErrorState::CredentialProblem)
    );
    assert_eq!(
        classify_error("rate limit; service unavailable"),
        Some(ErrorState::RateControlLimit)
    );
    for temporary in [
        "temporarily busy",
        "temporarily unavailable",
        "overloaded",
        "provider is busy",
        "service unavailable",
    ] {
        assert_eq!(
            classify_error(&format!("upstream {temporary}, retry")),
            Some(ErrorState::TemporaryLimit),
            "{temporary}"
        );
    }
    for rate in ["rate limit", "rate_limit", "too many requests"] {
        assert_eq!(
            classify_error(&format!("{rate} hit")),
            Some(ErrorState::RateControlLimit),
            "{rate}"
        );
    }
    assert_eq!(classify_error(""), None);
    assert_eq!(classify_error("context length exceeded"), None);
}

#[test]
fn error_state_funnel_guidance_only_for_funnel_owned_states() {
    let funnel_owned = [
        ErrorState::RateControlLimit,
        ErrorState::HardQuota,
        ErrorState::TemporaryLimit,
        ErrorState::CredentialProblem,
    ];
    for state in ErrorState::ALL {
        assert_eq!(
            state.funnel_guidance().is_some(),
            funnel_owned.contains(&state),
            "{state:?}"
        );
        assert!(!state.message().is_empty());
    }
    // Temporary states say so; final states say retrying will not help.
    assert!(
        ErrorState::RateControlLimit
            .funnel_guidance()
            .unwrap()
            .contains("temporary")
    );
    assert!(
        ErrorState::HardQuota
            .funnel_guidance()
            .unwrap()
            .contains("final")
    );
}

#[test]
fn credential_failure_marker_table_and_near_misses() {
    for marker in [
        "token refresh failed",
        "refresh_token_invalidated",
        "re-authenticate",
        "session has ended",
        "authentication_error",
        "invalid_grant",
        "invalid x-api-key",
        "invalid api key",
        "incorrect api key",
        "api key not valid",
        "token expired",
        "unauthorized",
        "oauth token expired",
        "no refresh token",
        "credentials have been revoked",
        "please log in again",
        "run /login",
    ] {
        assert!(error_looks_like_credential_failure(marker), "{marker}");
        assert!(
            error_looks_like_credential_failure(&marker.to_ascii_uppercase()),
            "case-insensitive: {marker}"
        );
    }
    for benign in [
        "401",
        "token budget exceeded",
        "api key rotation scheduled",
        "session resumed",
        "rate limit exceeded",
        "",
    ] {
        assert!(!error_looks_like_credential_failure(benign), "{benign}");
    }
}

#[test]
fn embedded_status_needle_precedence_and_bounds() {
    // Needles are tried in order, so an explicit "status:" wins over an
    // earlier "HTTP nnn" in the same string.
    assert_eq!(embedded_http_status("HTTP 500 then status: 400"), Some(400));
    assert_eq!(embedded_http_status("status:100"), Some(100));
    assert_eq!(embedded_http_status("status: 599"), Some(599));
    assert_eq!(embedded_http_status("status: 600"), None);
    assert_eq!(embedded_http_status("status: 99"), None);
    assert_eq!(embedded_http_status("status:  404"), Some(404));
    assert_eq!(embedded_http_status("\"status\": \"404\""), None);
    assert_eq!(embedded_http_status("http 42"), None);
    assert_eq!(embedded_http_status("status: abc, status: 404"), Some(404));
    assert_eq!(embedded_http_status("no codes here"), None);
    assert_eq!(embedded_http_status(""), None);
}

#[test]
fn retryable_message_4xx_veto_table() {
    for code in [400, 401, 403, 404, 410, 422, 451] {
        assert!(
            !is_retryable_message(&format!("status: {code} timeout overloaded")),
            "{code} must veto transient wording"
        );
    }
    // 408/409/429 escape the veto but still need transient evidence.
    assert!(is_retryable_message("status: 408 timeout"));
    assert!(!is_retryable_message("status: 408"));
    assert!(!is_retryable_message("status: 409"));
    assert!(!is_retryable_message("status: 429"));
    assert!(is_retryable_message("status: 429 throttled"));
}

#[test]
fn retryable_message_429_needs_rate_wording_with_boundaries() {
    assert!(is_retryable_message("429 rate limit"));
    assert!(is_retryable_message("(429) retry-after: 30"));
    assert!(is_retryable_message("error 429: quota exceeded"));
    assert!(!is_retryable_message("4290 rate limit"));
    assert!(!is_retryable_message("1429 rate limit"));
    assert!(!is_retryable_message("429 widgets in stock"));
}

#[test]
fn retryable_message_hard_quota_and_context_guard_veto() {
    assert!(!is_retryable_message(
        "insufficient_quota: overloaded, try again later"
    ));
    assert!(!is_retryable_message(
        "request exceeds context; timeout: 30s"
    ));
    assert!(!is_retryable_message(""));
    assert!(!is_retryable_message("model not found"));
    assert!(is_retryable_message("503 service unavailable"));
    assert!(!is_retryable_message("503"));
}

#[test]
fn failover_status_table_with_and_without_context() {
    use FailoverDecision::*;
    let table: &[(&str, FailoverDecision)] = &[
        ("status: 401", RetryAndMarkUnavailable),
        ("status: 402", RetryAndMarkUnavailable),
        ("status: 403", RetryAndMarkUnavailable),
        ("status: 408", RetryAndMarkUnavailable),
        ("status: 413", RetryNextProvider),
        ("status: 429", RetryAndMarkUnavailable),
        ("status: 500", RetryAndMarkUnavailable),
        ("status: 502", RetryAndMarkUnavailable),
        ("status: 503", RetryAndMarkUnavailable),
        ("status: 504", RetryAndMarkUnavailable),
        ("status: 400", None),
        ("status: 404", None),
        ("status: 422", None),
        // Parenthesised codes count for the has_status_code family
        // (401/402/403/413/429) but 408/5xx need an embedded-status label.
        ("request failed (401)", RetryAndMarkUnavailable),
        ("request failed (413)", RetryNextProvider),
        ("request failed (408)", None),
        ("request failed (500)", None),
        // Bare numbers in prose are counts, not statuses.
        ("requested 429 tokens, 403 remain, 413 used", None),
        ("worker 503 handled 500 of 504 jobs", None),
    ];
    for (error, expected) in table {
        assert_eq!(classify_failover_error_message(error), *expected, "{error}");
    }
}

#[test]
fn failover_precedence_context_then_rate_then_auth_then_transient() {
    use FailoverDecision::*;
    assert_eq!(
        classify_failover_error_message("context length exceeded; rate limit; unauthorized"),
        RetryNextProvider
    );
    assert_eq!(
        classify_failover_error_message("quota exhausted; unauthorized; service unavailable"),
        RetryAndMarkUnavailable
    );
    // The preflight context guard beats every other signal.
    assert_eq!(
        classify_failover_error_message(
            "openai-compatible request exceeds context; status: 429; unauthorized"
        ),
        None
    );
    assert_eq!(classify_failover_error_message(""), None);
    assert_eq!(classify_failover_error_message("all good"), None);
}

#[test]
fn failover_decision_flags_and_labels() {
    assert!(!FailoverDecision::None.should_failover());
    assert!(!FailoverDecision::None.should_mark_provider_unavailable());
    assert!(FailoverDecision::RetryNextProvider.should_failover());
    assert!(!FailoverDecision::RetryNextProvider.should_mark_provider_unavailable());
    assert!(FailoverDecision::RetryAndMarkUnavailable.should_failover());
    assert!(FailoverDecision::RetryAndMarkUnavailable.should_mark_provider_unavailable());
    let labels = [
        FailoverDecision::None.as_str(),
        FailoverDecision::RetryNextProvider.as_str(),
        FailoverDecision::RetryAndMarkUnavailable.as_str(),
    ];
    assert_eq!(labels.iter().collect::<HashSet<_>>().len(), 3);
}

#[test]
fn provider_health_interleaved_outcomes_and_reset() {
    let mut health = ProviderHealth::default();
    for _ in 0..2 {
        health.record_failure();
    }
    assert!(!health.should_avoid());
    health.record_success();
    assert_eq!(health.consecutive_failures(), 0);
    for _ in 0..ProviderHealth::AVOID_AFTER_FAILURES {
        health.record_failure();
    }
    assert!(health.should_avoid());
    health.record_failure();
    assert_eq!(
        health.consecutive_failures(),
        ProviderHealth::AVOID_AFTER_FAILURES + 1
    );
    health.reset();
    assert_eq!(health.consecutive_failures(), 0);
    assert!(!health.should_avoid());
}

#[test]
fn failover_prompt_parse_rejects_garbage_and_misplaced_prefix() {
    let prompt = ProviderFailoverPrompt {
        from_provider: "acme".into(),
        from_label: "Acme Ünïcode".into(),
        to_provider: "globex".into(),
        to_label: "Globex".into(),
        reason: "rate limit".into(),
        estimated_input_chars: 0,
        estimated_input_tokens: 0,
    };
    let message = prompt.to_error_message();
    assert_eq!(parse_failover_prompt_message(&message), Some(prompt));
    assert!(message.contains("resend about 0 input tokens (~0 chars)"));
    assert_eq!(parse_failover_prompt_message(""), None);
    assert_eq!(parse_failover_prompt_message("plain error"), None);
    assert_eq!(
        parse_failover_prompt_message(&format!("lead-in\n{message}")),
        None,
        "prefix must be on the first line"
    );
    assert_eq!(
        parse_failover_prompt_message("[alphacode-provider-failover]{not json}"),
        None
    );
    assert_eq!(
        parse_failover_prompt_message("[alphacode-provider-failover]{\"from_provider\":\"x\"}"),
        None,
        "missing fields do not parse"
    );
}

#[test]
fn backoff_hint_is_verbatim_even_outside_the_cap() {
    for hint in [
        Duration::ZERO,
        Duration::from_millis(1),
        Duration::from_secs(42),
        Duration::from_secs(86_400),
    ] {
        for reason in [
            RetryReason::RateLimited,
            RetryReason::ServerError,
            RetryReason::TransportFault,
            RetryReason::ServerHint,
        ] {
            assert_eq!(backoff_for(reason, 3, Some(hint)), hint);
        }
    }
}

#[test]
fn backoff_bases_and_cap_bounds_per_reason() {
    // Attempt 0: scaled == base, jitter 0.8..1.2 clamped to >= base.
    for _ in 0..64 {
        let rate = backoff_for(RetryReason::RateLimited, 0, None);
        assert!(
            (5_000..=6_000).contains(&(rate.as_millis() as u64)),
            "{rate:?}"
        );
        let hint = backoff_for(RetryReason::ServerHint, 0, None);
        assert!(
            (5_000..=6_000).contains(&(hint.as_millis() as u64)),
            "{hint:?}"
        );
        let transport = backoff_for(RetryReason::TransportFault, 0, None);
        assert!(
            (1_000..=1_200).contains(&(transport.as_millis() as u64)),
            "{transport:?}"
        );
        let server = backoff_for(RetryReason::ServerError, 0, None);
        assert!(
            (1_000..=1_200).contains(&(server.as_millis() as u64)),
            "{server:?}"
        );
        // Huge attempts: shift clamps at 5 (5s << 5 = 160s), jitter 0.8..1.2
        // then clamps to the 180s cap.
        let capped = backoff_for(RetryReason::RateLimited, u32::MAX, None);
        assert!(
            (128_000..=180_000).contains(&(capped.as_millis() as u64)),
            "{capped:?}"
        );
    }
}

#[test]
fn retry_reason_labels_and_default() {
    assert_eq!(RetryReason::default(), RetryReason::TransportFault);
    let labels: Vec<String> = [
        RetryReason::RateLimited,
        RetryReason::ServerError,
        RetryReason::TransportFault,
        RetryReason::ServerHint,
    ]
    .iter()
    .map(ToString::to_string)
    .collect();
    assert_eq!(labels.iter().collect::<HashSet<_>>().len(), 4);
    assert!(labels.iter().all(|label| !label.is_empty()));
}

#[test]
fn retry_policy_presets_and_callback_attachment() {
    let default = RetryPolicy::default();
    assert_eq!(default.max_attempts, 5);
    assert!(!default.retry_non_idempotent);
    assert_eq!(default.initial_response_timeout, Duration::from_secs(30));
    assert!(default.on_retry.is_none());

    let tools = RetryPolicy::for_http_tools();
    assert_eq!(tools.max_attempts, 3);
    assert!(!tools.retry_non_idempotent);
    assert_eq!(tools.initial_response_timeout, Duration::from_secs(15));

    let streaming = RetryPolicy::for_streaming();
    assert!(streaming.retry_non_idempotent);
    assert!(streaming.max_attempts >= 1);

    let with_callback = default.with_on_retry(std::sync::Arc::new(|_| {}));
    assert!(with_callback.on_retry.is_some());
    assert!(format!("{with_callback:?}").contains("<callback>"));
}

#[test]
fn retry_exhausted_display_and_anyhow_chain() {
    let with_status = RetryExhausted {
        attempts: 5,
        last_status: Some(503),
        last_message: "service unavailable".into(),
        last_server_hint: Some(Duration::from_secs(9)),
        source: anyhow::anyhow!("root cause"),
    };
    assert_eq!(
        with_status.to_string(),
        "request failed after 5 attempt(s): service unavailable (status 503)"
    );
    let error = into_anyhow(with_status);
    let recovered = error.downcast_ref::<RetryExhausted>().unwrap();
    assert_eq!(recovered.attempts, 5);
    assert_eq!(recovered.last_server_hint, Some(Duration::from_secs(9)));

    let without_status = RetryExhausted {
        attempts: 1,
        last_status: None,
        last_message: "boom".into(),
        last_server_hint: None,
        source: anyhow::anyhow!("root"),
    };
    assert_eq!(
        without_status.to_string(),
        "request failed after 1 attempt(s): boom"
    );
}

// ---------------------------------------------------------------------------
// Retry-After parsing (behaviour only; the retry core itself is frozen)
// ---------------------------------------------------------------------------

fn retry_headers(value: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(RETRY_AFTER, HeaderValue::from_str(value).unwrap());
    headers
}

#[test]
fn retry_after_header_delta_seconds_table() {
    let remaining = |value: &str| retry_after(&retry_headers(value)).map(RetryAfter::remaining);
    assert_eq!(remaining("0"), Some(Duration::ZERO));
    assert!(
        remaining("7").is_some_and(|d| d <= Duration::from_secs(7) && d > Duration::from_secs(6))
    );
    assert!(remaining(" 42 ").is_some_and(|d| d > Duration::from_secs(41)));
    assert!(remaining("0007").is_some_and(|d| d > Duration::from_secs(6)));
    for garbage in ["", " ", "+42", "-5", "42s", "4.2", "soon", "4 2", "0x10"] {
        assert_eq!(remaining(garbage), None, "{garbage:?} is not a delay");
    }
    assert_eq!(retry_after(&HeaderMap::new()), None);
}

#[test]
fn retry_after_header_non_ascii_value_is_ignored() {
    let mut headers = HeaderMap::new();
    headers.insert(RETRY_AFTER, HeaderValue::from_bytes(&[0xff, 0xfe]).unwrap());
    assert_eq!(retry_after(&headers).map(RetryAfter::remaining), None);
}

#[test]
fn retry_after_header_http_date_formats() {
    // All three HTTP-date spellings of a past instant mean "no wait".
    for past in [
        "Wed, 21 Oct 2015 07:28:00 GMT",
        "Wednesday, 21-Oct-15 07:28:00 GMT",
        "Wed Oct 21 07:28:00 2015",
    ] {
        assert_eq!(
            retry_after(&retry_headers(past)).map(RetryAfter::remaining),
            Some(Duration::ZERO),
            "{past}"
        );
    }
    let future = SystemTime::now() + Duration::from_secs(3_600);
    let value = httpdate::fmt_http_date(future);
    let remaining = retry_after(&retry_headers(&value))
        .map(RetryAfter::remaining)
        .unwrap();
    assert!(remaining <= Duration::from_secs(3_600));
    assert!(remaining > Duration::from_secs(3_500));
    assert_eq!(
        retry_after(&retry_headers("Wed, 99 Oct 2015 07:28:00 GMT")).map(RetryAfter::remaining),
        None
    );
}

#[test]
fn retry_after_header_oversized_digits_cap_at_horizon() {
    let remaining = retry_after(&retry_headers(&"9".repeat(64)))
        .map(RetryAfter::remaining)
        .unwrap();
    assert!(remaining <= MAX_RETRY_AFTER);
    assert!(remaining > MAX_RETRY_AFTER - Duration::from_secs(60));
}

#[test]
fn retry_after_text_extraction_shapes() {
    let cases: &[(&str, Option<u64>)] = &[
        (r#"{"retry_after_seconds":42}"#, Some(42)),
        (r#"{"retry_after_seconds": 42}"#, Some(42)),
        (r#"{"retry_after_seconds":"42"}"#, Some(42)),
        (r#"{"retry_after_seconds":42.9}"#, Some(42)),
        (r#"{"retry_after_seconds":42abc}"#, Some(42)),
        (r#"{"retry_after_seconds":0}"#, None),
        (r#"{"retry_after_seconds":-5}"#, None),
        (r#"{"retry_after_seconds"}"#, None),
        (r#"{"Retry_After_Seconds":42}"#, None),
        ("retry after 42 seconds", None),
        ("", None),
    ];
    for (text, expected) in cases {
        assert_eq!(retry_after_seconds_from_text(text), *expected, "{text}");
    }
}

#[test]
fn retry_after_text_raw_key_and_zero_skipping_precedence() {
    // The raw key is searched first regardless of position in the body.
    assert_eq!(
        retry_after_seconds_from_text(r#"{"retry_after_seconds":10,"retry_after_seconds_raw":20}"#),
        Some(20)
    );
    // A zero raw value falls through to the plain key.
    assert_eq!(
        retry_after_seconds_from_text(r#"{"retry_after_seconds_raw":0,"retry_after_seconds":15}"#),
        Some(15)
    );
    // A zero occurrence is skipped for a later positive one.
    assert_eq!(
        retry_after_seconds_from_text(r#"{"retry_after_seconds":0,"retry_after_seconds":30}"#),
        Some(30)
    );
    assert_eq!(
        retry_after_seconds_from_text(&format!("{{\"retry_after_seconds\":{}}}", "9".repeat(40))),
        Some(MAX_RETRY_AFTER.as_secs())
    );
}

#[test]
fn error_with_retry_after_longer_hint_wins_either_way() {
    let header_long = error_with_retry_after(
        r#"{"retry_after_seconds":5}"#.into(),
        Some(RetryAfter::new(Duration::from_secs(60))),
    );
    let remaining = retry_after_from_error(&header_long).unwrap();
    assert!(remaining > Duration::from_secs(59) && remaining <= Duration::from_secs(60));

    let body_long = error_with_retry_after(
        r#"{"retry_after_seconds":60}"#.into(),
        Some(RetryAfter::new(Duration::from_secs(5))),
    );
    let remaining = retry_after_from_error(&body_long).unwrap();
    assert!(remaining > Duration::from_secs(59) && remaining <= Duration::from_secs(60));

    let body_only = error_with_retry_after(r#"{"retry_after_seconds":30}"#.into(), None);
    assert!(retry_after_from_error(&body_only).is_some_and(|d| d > Duration::from_secs(29)));

    let neither = error_with_retry_after("plain failure".into(), None);
    assert_eq!(retry_after_from_error(&neither), None);
    assert_eq!(neither.to_string(), "plain failure");
}

#[test]
fn error_with_retry_after_preserves_multiline_message() {
    let message = "line one\nline two: {\"retry_after_seconds\":30}\nline three".to_string();
    let error = error_with_retry_after(message.clone(), None).context("outer");
    assert_eq!(format!("{error:#}"), format!("outer: {message}"));
    assert!(retry_after_from_error(&error).is_some());
}

#[test]
fn requires_manual_retry_boundary_at_automatic_wait() {
    assert_eq!(MAX_AUTOMATIC_WAIT, Duration::from_secs(180));
    let at = error_with_retry_after(r#"{"retry_after_seconds":180}"#.into(), None);
    assert!(!requires_manual_retry(&at));
    let over = error_with_retry_after(r#"{"retry_after_seconds":181}"#.into(), None);
    assert!(requires_manual_retry(&over));
    // A bare anyhow error whose text carries the hint also counts.
    let bare = anyhow::anyhow!(r#"{{"retry_after_seconds":999}}"#);
    assert!(requires_manual_retry(&bare));
    assert!(!requires_manual_retry(&anyhow::anyhow!("boom")));
    let header_over = error_with_retry_after(
        "rate limited".into(),
        Some(RetryAfter::new(Duration::from_secs(181))),
    );
    assert!(requires_manual_retry(&header_over));
}

#[test]
fn retry_after_new_caps_and_zero_is_elapsed() {
    assert_eq!(RetryAfter::new(Duration::ZERO).remaining(), Duration::ZERO);
    let capped = RetryAfter::new(MAX_RETRY_AFTER + Duration::from_secs(86_400)).remaining();
    assert!(capped <= MAX_RETRY_AFTER);
    assert!(capped > MAX_RETRY_AFTER - Duration::from_secs(60));
}

#[test]
fn retry_delay_zero_hint_still_wins_over_backoff() {
    assert_eq!(retry_delay(5, 10_000, Some(Duration::ZERO)), Duration::ZERO);
    let unhinted = retry_delay(1, 1_000, None);
    assert!((800..=1_200).contains(&(unhinted.as_millis() as u64)));
}

#[tokio::test]
async fn observe_error_body_hint_only_for_429_and_503() {
    let url = url::Url::parse("https://example.invalid/v1").unwrap();
    let body = r#"{"retry_after_seconds":600}"#;
    for status in [
        reqwest::StatusCode::BAD_REQUEST,
        reqwest::StatusCode::UNAUTHORIZED,
        reqwest::StatusCode::INTERNAL_SERVER_ERROR,
        reqwest::StatusCode::OK,
    ] {
        assert!(
            observe_error_body_retry_after(&url, status, None, body)
                .await
                .is_none(),
            "{status} must not adopt a body hint"
        );
    }
    for status in [
        reqwest::StatusCode::TOO_MANY_REQUESTS,
        reqwest::StatusCode::SERVICE_UNAVAILABLE,
    ] {
        let hint = observe_error_body_retry_after(&url, status, None, body)
            .await
            .unwrap();
        assert!(hint.remaining() > Duration::from_secs(599));
    }
}

#[tokio::test]
async fn observe_error_body_hint_never_shortens_header_hint() {
    let url = url::Url::parse("https://example.invalid/v1").unwrap();
    let status = reqwest::StatusCode::TOO_MANY_REQUESTS;
    let header = Some(RetryAfter::new(Duration::from_secs(900)));
    let kept =
        observe_error_body_retry_after(&url, status, header, r#"{"retry_after_seconds":60}"#)
            .await
            .unwrap();
    assert!(kept.remaining() > Duration::from_secs(899));

    let grown = observe_error_body_retry_after(
        &url,
        status,
        Some(RetryAfter::new(Duration::from_secs(60))),
        r#"{"retry_after_seconds":900}"#,
    )
    .await
    .unwrap();
    assert!(grown.remaining() > Duration::from_secs(899));

    let untouched = observe_error_body_retry_after(&url, status, header, "no hint here").await;
    assert!(untouched.is_some_and(|hint| hint.remaining() > Duration::from_secs(899)));
}

// ---------------------------------------------------------------------------
// Transport classification, SSE buffer cap, branding, capped body reads
// ---------------------------------------------------------------------------

#[test]
fn transient_transport_pattern_families() {
    for error in [
        "ssl error: handshake failure",
        "ssl_error certificate",
        "certificate verify failed",
        "cert has expired",
        "decryption failed or bad record mac",
        "temporary failure in name resolution",
        "no route to host",
        "network is unreachable",
        "host is unreachable",
        "dns probe failed",
        "connection refused (os error 111)",
        "connection aborted",
        "connection pool closed",
        "broken connection",
        "peer closed connection without close_notify",
        "eof before message complete",
        "channel closed",
        "channel receive error",
        "socket closed",
        "http2 error: go away",
        "enhance_your_calm",
        "incomplete message",
        "error reading response",
        "io error: reset",
        "server too busy",
        "capacity exceeded",
        "try again later",
        "service temporarily unavailable",
        "server is overloaded",
    ] {
        assert!(is_transient_transport_error(error), "{error}");
    }
}

#[test]
fn transient_transport_is_case_insensitive_and_unicode_safe() {
    assert!(is_transient_transport_error("CONNECTION RESET BY PEER"));
    assert!(is_transient_transport_error("Http2 Error: GOAWAY"));
    assert!(is_transient_transport_error(
        "réseau: connection refused 🔌"
    ));
    assert!(!is_transient_transport_error("RÉSEAU INDISPONIBLE"));
}

#[test]
fn transient_transport_negatives() {
    for error in [
        "",
        "400 bad request: invalid parameter",
        "model not found",
        "connection",
        "stream",
        "error",
        "certificate",
        "invalid x-api-key",
        "context length exceeded",
        "the request was well-formed but rejected",
    ] {
        assert!(!is_transient_transport_error(error), "{error:?}");
    }
}

#[test]
fn transient_transport_pattern_across_stack_buffer_boundary() {
    // Inputs up to 512 bytes lowercase into a stack buffer; longer inputs
    // take the heap path. A pattern straddling either boundary must match.
    for prefix_len in [0usize, 100, 495, 496, 497, 510, 511, 512, 513, 4_096] {
        let error = format!("{}connection reset", "x".repeat(prefix_len));
        assert!(
            is_transient_transport_error(&error),
            "prefix {prefix_len} (total {})",
            error.len()
        );
    }
    let clean_long = "x".repeat(8_192);
    assert!(!is_transient_transport_error(&clean_long));
}

#[test]
fn sse_append_exact_cap_boundary_and_rejection_atomicity() {
    let mut buffer = "x".repeat(MAX_SSE_INCOMPLETE_BUFFER_BYTES - 3);
    append_sse_chunk(&mut buffer, "abc").unwrap();
    assert_eq!(buffer.len(), MAX_SSE_INCOMPLETE_BUFFER_BYTES);
    append_sse_chunk(&mut buffer, "").unwrap();
    let error = append_sse_chunk(&mut buffer, "d").unwrap_err();
    assert_eq!(buffer.len(), MAX_SSE_INCOMPLETE_BUFFER_BYTES);
    assert!(error.to_string().contains("incomplete-event"));
}

#[test]
fn sse_append_counts_bytes_and_ensure_cap_reports_sizes() {
    let mut buffer = "x".repeat(MAX_SSE_INCOMPLETE_BUFFER_BYTES - 1);
    assert!(append_sse_chunk(&mut buffer, "é").is_err());
    assert_eq!(buffer.len(), MAX_SSE_INCOMPLETE_BUFFER_BYTES - 1);

    assert!(ensure_sse_incomplete_within_cap(0).is_ok());
    assert!(ensure_sse_incomplete_within_cap(MAX_SSE_INCOMPLETE_BUFFER_BYTES).is_ok());
    let error = ensure_sse_incomplete_within_cap(usize::MAX).unwrap_err();
    let text = error.to_string();
    assert!(text.contains(&usize::MAX.to_string()), "{text}");
    assert!(
        text.contains(&MAX_SSE_INCOMPLETE_BUFFER_BYTES.to_string()),
        "{text}"
    );
}

#[test]
fn alphacode_brand_appends_once_and_only_when_fully_present() {
    let branded = with_alphacode_brand("SomeClient/1.0");
    assert!(branded.starts_with("SomeClient/1.0 Alphacode/"));
    assert!(branded.contains(ALPHACODE_HOMEPAGE));
    assert_eq!(with_alphacode_brand(&branded), branded, "idempotent");

    // Partial branding (name without homepage, or homepage alone) is not
    // enough: the full brand is appended.
    let partial = with_alphacode_brand("Alphacode/0.0.1");
    assert!(partial.contains(ALPHACODE_HOMEPAGE));
    assert_ne!(partial, "Alphacode/0.0.1");
    let homepage_only = with_alphacode_brand(ALPHACODE_HOMEPAGE);
    assert!(homepage_only.contains("Alphacode/"));

    assert!(ALPHACODE_USER_AGENT.starts_with("Alphacode/"));
    assert!(ALPHACODE_USER_AGENT.contains(ALPHACODE_HOMEPAGE));
}

#[tokio::test]
async fn capped_body_text_is_lossy_and_cap_is_exact() {
    let response = |body: &'static str| reqwest::Response::from(http::Response::new(body));
    assert_eq!(
        read_body_capped_text(response("hello"), 5).await.unwrap(),
        "hello"
    );
    assert!(read_body_capped_text(response("hello"), 4).await.is_err());
    assert_eq!(read_body_capped_text(response(""), 0).await.unwrap(), "");

    let invalid_utf8 = reqwest::Response::from(http::Response::new(vec![0xff, b'a', 0xfe]));
    let text = read_body_capped_text(invalid_utf8, 16).await.unwrap();
    assert!(text.contains('a'));
    assert!(text.contains('\u{fffd}'), "lossy replacement: {text:?}");
}

#[tokio::test]
async fn http_error_body_returns_body_or_described_failure() {
    let ok = reqwest::Response::from(http::Response::new("upstream said no"));
    assert_eq!(http_error_body(ok, "catalog").await, "upstream said no");

    // Over the 1 MiB error-body cap, the failure is described with the
    // caller's context instead of silently returning an empty string.
    let huge = "x".repeat(1024 * 1024 + 1);
    let oversized = reqwest::Response::from(http::Response::new(huge));
    let described = http_error_body(oversized, "catalog").await;
    assert!(
        described.contains("failed to read catalog response body"),
        "{described}"
    );
}

// ---------------------------------------------------------------------------
// Stream guard protocol
// ---------------------------------------------------------------------------

fn event_stream(events: Vec<StreamEvent>) -> EventStream {
    Box::pin(futures::stream::iter(events.into_iter().map(Ok)))
}

async fn guarded(
    events: Vec<StreamEvent>,
    provider_manages_tools: bool,
) -> Vec<anyhow::Result<StreamEvent>> {
    guard_stream(event_stream(events), provider_manages_tools)
        .collect()
        .await
}

fn tool_start(id: &str) -> StreamEvent {
    StreamEvent::ToolUseStart {
        id: id.into(),
        name: "write".into(),
    }
}

fn message_end() -> StreamEvent {
    StreamEvent::MessageEnd { stop_reason: None }
}

fn last_error(output: &[anyhow::Result<StreamEvent>]) -> String {
    output
        .last()
        .expect("at least one item")
        .as_ref()
        .unwrap_err()
        .to_string()
}

#[tokio::test]
async fn guard_passes_well_formed_tool_stream_in_order() {
    let output = guarded(
        vec![
            StreamEvent::ThinkingStart,
            StreamEvent::ThinkingDelta("plan".into()),
            StreamEvent::TextDelta("working".into()),
            tool_start("a"),
            StreamEvent::ToolInputDelta("{\"path\":".into()),
            StreamEvent::ToolInputDelta("\"x\"}".into()),
            StreamEvent::ToolUseEnd,
            tool_start("b"),
            StreamEvent::ToolInputDelta("{}".into()),
            StreamEvent::ToolUseEnd,
            message_end(),
        ],
        false,
    )
    .await;
    assert_eq!(output.len(), 11);
    assert!(output.iter().all(Result::is_ok));
}

#[tokio::test]
async fn guard_empty_stream_is_incomplete_not_empty_success() {
    let output = guarded(vec![], false).await;
    assert_eq!(output.len(), 1);
    assert_eq!(last_error(&output), INCOMPLETE_STREAM);
}

#[tokio::test]
async fn guard_rejects_tool_protocol_violations_and_terminates() {
    let cases: Vec<Vec<StreamEvent>> = vec![
        // Arguments outside a tool call.
        vec![StreamEvent::ToolInputDelta("{}".into()), message_end()],
        // End without start.
        vec![StreamEvent::ToolUseEnd, message_end()],
        // Nested start.
        vec![tool_start("a"), tool_start("b"), message_end()],
        // Blank id / blank name.
        vec![
            StreamEvent::ToolUseStart {
                id: "  ".into(),
                name: "write".into(),
            },
            message_end(),
        ],
        vec![
            StreamEvent::ToolUseStart {
                id: "a".into(),
                name: String::new(),
            },
            message_end(),
        ],
    ];
    for events in cases {
        let output = guarded(events, false).await;
        assert!(
            output.last().is_some_and(Result::is_err),
            "must end in error: {output:?}"
        );
        assert!(
            !output
                .iter()
                .any(|event| matches!(event, Ok(StreamEvent::MessageEnd { .. }))),
            "nothing after the violation is emitted"
        );
    }
}

#[tokio::test]
async fn guard_duplicate_tool_id_across_completed_calls_rejected() {
    let output = guarded(
        vec![
            tool_start("same"),
            StreamEvent::ToolInputDelta("{}".into()),
            StreamEvent::ToolUseEnd,
            tool_start("same"),
            message_end(),
        ],
        false,
    )
    .await;
    assert!(last_error(&output).contains("duplicate tool call ID"));
}

#[tokio::test]
async fn guard_accepts_encoded_argument_forms() {
    for arguments in [
        "",
        "null",
        "  {}  ",
        "{\"a\":{\"b\":[1,2,{\"c\":null}]}}",
        r#""{\"a\":1}""#,
        r#"[{"a":1}]"#,
        " \n {\"a\": \"é\"} \t",
    ] {
        let output = guarded(
            vec![
                tool_start("a"),
                StreamEvent::ToolInputDelta(arguments.into()),
                StreamEvent::ToolUseEnd,
                message_end(),
            ],
            false,
        )
        .await;
        assert!(
            output.iter().all(Result::is_ok),
            "arguments {arguments:?} must be accepted: {output:?}"
        );
    }
}

#[tokio::test]
async fn guard_rejects_non_object_argument_forms() {
    for arguments in [
        "[]",
        "[1]",
        "123",
        "true",
        "\"hello\"",
        "{bad}",
        "{\"a\":1} extra",
        "{\"a\":1}{\"b\":2}",
        "nullx",
    ] {
        let output = guarded(
            vec![
                tool_start("a"),
                StreamEvent::ToolInputDelta(arguments.into()),
                StreamEvent::ToolUseEnd,
                message_end(),
            ],
            false,
        )
        .await;
        assert!(
            is_recoverable_tool_stream_error(&last_error(&output)),
            "arguments {arguments:?} must be a recoverable rejection"
        );
        assert!(
            !output
                .iter()
                .any(|event| matches!(event, Ok(StreamEvent::ToolUseEnd))),
            "rejected call never reaches execution"
        );
    }
}

#[tokio::test]
async fn guard_argument_encoding_depth_is_bounded() {
    let encode = |inner: &str| serde_json::to_string(inner).unwrap();
    let triple = encode(&encode(&encode("{}")));
    let output = guarded(
        vec![
            tool_start("a"),
            StreamEvent::ToolInputDelta(triple),
            StreamEvent::ToolUseEnd,
            message_end(),
        ],
        false,
    )
    .await;
    assert!(output.iter().all(Result::is_ok), "triple-encoded object ok");

    let quadruple = encode(&encode(&encode(&encode("{}"))));
    let output = guarded(
        vec![
            tool_start("a"),
            StreamEvent::ToolInputDelta(quadruple),
            StreamEvent::ToolUseEnd,
            message_end(),
        ],
        false,
    )
    .await;
    assert!(is_recoverable_tool_stream_error(&last_error(&output)));
}

#[tokio::test]
async fn guard_native_tool_calls_need_unique_nonblank_ids() {
    let native = |id: &str| StreamEvent::NativeToolCall {
        request_id: id.into(),
        tool_name: "search".into(),
        input: json!({"q": "x"}),
    };
    let ok = guarded(vec![native("n1"), native("n2"), message_end()], false).await;
    assert!(ok.iter().all(Result::is_ok));
    for events in [
        vec![native("n1"), native("n1"), message_end()],
        vec![native(" "), message_end()],
        // A native id also collides with a streamed tool id.
        vec![
            tool_start("n1"),
            StreamEvent::ToolInputDelta("{}".into()),
            StreamEvent::ToolUseEnd,
            native("n1"),
            message_end(),
        ],
    ] {
        let output = guarded(events, false).await;
        assert!(output.last().is_some_and(Result::is_err), "{output:?}");
    }
}

#[tokio::test]
async fn guard_rollback_resets_attempt_but_not_after_side_effects() {
    // Rollback before completion clears tool ids for the fresh attempt.
    let output = guarded(
        vec![
            tool_start("a"),
            StreamEvent::ToolInputDelta("{}".into()),
            StreamEvent::ToolUseEnd,
            StreamEvent::RetryRollback { attempt: 2, max: 3 },
            tool_start("a"),
            StreamEvent::ToolInputDelta("{}".into()),
            StreamEvent::ToolUseEnd,
            message_end(),
        ],
        false,
    )
    .await;
    assert!(output.iter().all(Result::is_ok), "{output:?}");

    // After completion, after a native call, or when the provider manages
    // tools, a rollback could duplicate side effects and is rejected.
    for (events, manages) in [
        (
            vec![
                message_end(),
                StreamEvent::RetryRollback { attempt: 2, max: 3 },
            ],
            false,
        ),
        (
            vec![
                StreamEvent::NativeToolCall {
                    request_id: "n1".into(),
                    tool_name: "search".into(),
                    input: json!({}),
                },
                StreamEvent::RetryRollback { attempt: 2, max: 3 },
            ],
            false,
        ),
        (
            vec![StreamEvent::RetryRollback { attempt: 2, max: 3 }],
            true,
        ),
    ] {
        let output = guarded(events, manages).await;
        assert!(output.last().is_some_and(Result::is_err), "{output:?}");
    }
}

#[tokio::test]
async fn guard_post_end_metadata_passes_output_drops() {
    let output = guarded(
        vec![
            message_end(),
            StreamEvent::TextDelta("late".into()),
            StreamEvent::ThinkingDelta("late".into()),
            StreamEvent::TokenUsage {
                input_tokens: Some(3),
                output_tokens: Some(4),
                cache_read_input_tokens: None,
                cache_creation_input_tokens: None,
            },
            StreamEvent::UpstreamProvider {
                provider: "acme".into(),
            },
            StreamEvent::Error {
                message: "late error".into(),
                retry_after_secs: None,
            },
            StreamEvent::ToolResult {
                tool_use_id: "a".into(),
                content: "done".into(),
                is_error: false,
            },
        ],
        false,
    )
    .await;
    assert_eq!(output.len(), 4, "{output:?}");
    assert!(matches!(output[0], Ok(StreamEvent::MessageEnd { .. })));
    assert!(matches!(output[1], Ok(StreamEvent::TokenUsage { .. })));
    assert!(matches!(
        output[2],
        Ok(StreamEvent::UpstreamProvider { .. })
    ));
    assert!(matches!(output[3], Ok(StreamEvent::Error { .. })));

    // Provider-managed sessions keep tool results after the end marker.
    let managed = guarded(
        vec![
            message_end(),
            StreamEvent::ToolResult {
                tool_use_id: "a".into(),
                content: "done".into(),
                is_error: false,
            },
        ],
        true,
    )
    .await;
    assert_eq!(managed.len(), 2);
}

#[tokio::test]
async fn guard_upstream_error_passes_through_and_terminates() {
    let items: Vec<anyhow::Result<StreamEvent>> = vec![
        Ok(StreamEvent::TextDelta("partial".into())),
        Err(anyhow::anyhow!("connection reset")),
        Ok(message_end()),
    ];
    let stream: EventStream = Box::pin(futures::stream::iter(items));
    let output: Vec<_> = guard_stream(stream, false).collect().await;
    assert_eq!(output.len(), 2, "no synthetic incomplete error appended");
    assert_eq!(last_error(&output), "connection reset");
}

#[tokio::test]
async fn guard_leaked_reasoning_markup_variants() {
    let leaked = ")<arg_key>command\">x</rfl:parameter>|";
    let run = |thinking: &str, manages: bool, with_tool: bool| {
        let mut events = vec![StreamEvent::ThinkingDelta(thinking.into())];
        if with_tool {
            events.push(tool_start("a"));
            events.push(StreamEvent::ToolInputDelta("{}".into()));
            events.push(StreamEvent::ToolUseEnd);
        }
        events.push(message_end());
        guarded(events, manages)
    };
    // The genuine leak shape is a recoverable rejection.
    let output = run(leaked, false, false).await;
    assert!(is_recoverable_tool_stream_error(&last_error(&output)));
    // Leading whitespace does not disguise it.
    let output = run(&format!("  \n{leaked}"), false, false).await;
    assert!(is_recoverable_tool_stream_error(&last_error(&output)));
    // Ordinary reasoning that merely quotes the markup is fine.
    let output = run(&format!("explaining: {leaked}"), false, false).await;
    assert!(output.iter().all(Result::is_ok));
    // Only one marker present: fine.
    let output = run(")<arg_key>command", false, false).await;
    assert!(output.iter().all(Result::is_ok));
    let output = run(")</rfl:parameter>", false, false).await;
    assert!(output.iter().all(Result::is_ok));
    // Closing marker before the argument marker: not the leak shape.
    let output = run(")</rfl:parameter><arg_key>x", false, false).await;
    assert!(output.iter().all(Result::is_ok));
    // Provider-managed tools / an actual tool call both excuse it.
    let output = run(leaked, true, false).await;
    assert!(output.iter().all(Result::is_ok));
    let output = run(leaked, false, true).await;
    assert!(output.iter().all(Result::is_ok));
}

#[test]
fn recoverable_stream_error_recognition_is_exact() {
    for reason in [
        "tool arguments must contain a complete JSON object",
        "message ended with an unfinished tool call",
        "tool call markup leaked into reasoning without a tool call",
    ] {
        assert!(is_recoverable_tool_stream_error(&format!(
            "Invalid provider stream: {reason}"
        )));
        assert!(is_recoverable_tool_stream_error(&format!(
            "context line\n  Invalid provider stream: {reason}  \nmore"
        )));
        assert!(!is_recoverable_tool_stream_error(reason));
        assert!(!is_recoverable_tool_stream_error(&format!(
            "Invalid provider stream: {reason}!"
        )));
    }
    assert!(!is_recoverable_tool_stream_error(INCOMPLETE_STREAM));
    assert!(!is_recoverable_tool_stream_error(""));
    let reminder = tool_argument_recovery_reminder(
        "Invalid provider stream: message ended with an unfinished tool call",
    )
    .unwrap();
    assert!(reminder.contains("was not executed"));
    assert_eq!(tool_argument_recovery_reminder("connection reset"), None);
}

// ---------------------------------------------------------------------------
// Schema conversion
// ---------------------------------------------------------------------------

#[test]
fn compatible_schema_strips_every_unsupported_keyword() {
    for keyword in [
        "uniqueItems",
        "contains",
        "minContains",
        "maxContains",
        "unevaluatedItems",
        "unevaluatedProperties",
        "propertyNames",
        "minProperties",
        "maxProperties",
        "dependentSchemas",
        "dependentRequired",
        "if",
        "then",
        "else",
        "not",
    ] {
        let schema = json!({
            "type": "object",
            keyword: {"nested": true},
            "properties": {
                "items": {"type": "array", keyword: true, "minItems": 1}
            }
        });
        let normalized = openai_compatible_schema(&schema);
        assert!(normalized.get(keyword).is_none(), "{keyword} at top level");
        assert!(
            normalized["properties"]["items"].get(keyword).is_none(),
            "{keyword} nested in a property"
        );
        assert_eq!(normalized["properties"]["items"]["minItems"], json!(1));
    }
}

#[test]
fn compatible_schema_oneof_becomes_anyof_at_every_depth() {
    let schema = json!({
        "oneOf": [
            {"type": "string"},
            {"type": "object", "properties": {"x": {"oneOf": [{"type": "integer"}]}}}
        ]
    });
    let normalized = openai_compatible_schema(&schema);
    assert!(normalized.get("oneOf").is_none());
    assert_eq!(normalized["anyOf"][0], json!({"type": "string"}));
    assert_eq!(
        normalized["anyOf"][1]["properties"]["x"]["anyOf"][0],
        json!({"type": "integer"})
    );
    // A property *named* oneOf keeps its name; its schema still converts.
    let named = openai_compatible_schema(&json!({
        "type": "object",
        "properties": {"oneOf": {"oneOf": [{"type": "boolean"}]}}
    }));
    assert_eq!(
        named["properties"]["oneOf"]["anyOf"][0],
        json!({"type": "boolean"})
    );
}

#[test]
fn compatible_schema_data_keywords_pass_through_verbatim() {
    // enum/const/default/examples carry data, not schemas: keyword-shaped
    // objects inside them must not be rewritten.
    let schema = json!({
        "type": "object",
        "properties": {
            "mode": {
                "enum": [{"uniqueItems": true, "oneOf": [1]}],
                "const": {"not": "data"},
                "default": {"if": "then"},
                "examples": [{"contains": 1}]
            }
        }
    });
    let normalized = openai_compatible_schema(&schema);
    assert_eq!(normalized, schema);
}

#[test]
fn compatible_schema_defs_and_pattern_properties_recurse() {
    let schema = json!({
        "$defs": {"a": {"type": "array", "uniqueItems": true}},
        "definitions": {"b": {"oneOf": [{"type": "string"}]}},
        "patternProperties": {"^x": {"type": "string", "not": {}}}
    });
    let normalized = openai_compatible_schema(&schema);
    assert!(normalized["$defs"]["a"].get("uniqueItems").is_none());
    assert!(normalized["definitions"]["b"].get("anyOf").is_some());
    assert!(normalized["patternProperties"]["^x"].get("not").is_none());
}

#[test]
fn compatible_schema_non_object_roots_pass_through() {
    for schema in [json!("string"), json!(42), json!(true), json!(null)] {
        assert_eq!(openai_compatible_schema(&schema), schema);
    }
    let array = json!([{"uniqueItems": true}, {"type": "string"}]);
    assert_eq!(
        openai_compatible_schema(&array),
        json!([{}, {"type": "string"}])
    );
    assert_eq!(openai_compatible_schema(&json!({})), json!({}));
}

#[test]
fn compatible_schema_allof_merge_rules() {
    let schema = json!({
        "description": "outer wins",
        "allOf": [
            {
                "description": "inner loses",
                "title": "from branch",
                "type": "object",
                "properties": {"a": {"type": "string"}},
                "required": ["a"],
                "additionalProperties": true
            },
            {
                "properties": {"a": {"minLength": 2}, "b": {"type": "integer"}},
                "required": ["b", "a"],
                "additionalProperties": false
            }
        ]
    });
    let normalized = openai_compatible_schema(&schema);
    assert!(normalized.get("allOf").is_none());
    assert_eq!(normalized["description"], json!("outer wins"));
    assert_eq!(normalized["title"], json!("from branch"));
    // Same property deep-merges instead of replacing.
    assert_eq!(
        normalized["properties"]["a"],
        json!({"type": "string", "minLength": 2})
    );
    assert_eq!(normalized["properties"]["b"], json!({"type": "integer"}));
    // Required unions without duplicates.
    let required: HashSet<&str> = normalized["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(required, HashSet::from(["a", "b"]));
    // additionalProperties: false in any branch wins.
    assert_eq!(normalized["additionalProperties"], json!(false));
}

#[test]
fn compatible_schema_allof_non_object_branch_falls_back_to_anyof() {
    let schema = json!({
        "type": "object",
        "allOf": [{"properties": {"a": {"type": "string"}}}, true, "junk"]
    });
    let normalized = openai_compatible_schema(&schema);
    assert!(normalized.get("allOf").is_none());
    assert_eq!(normalized["properties"]["a"], json!({"type": "string"}));
    assert_eq!(normalized["anyOf"], json!([true, "junk"]));

    let empty = openai_compatible_schema(&json!({"type": "object", "allOf": []}));
    assert_eq!(empty, json!({"type": "object"}));
}

#[test]
fn compatible_schema_is_idempotent() {
    let schema = json!({
        "type": "object",
        "minProperties": 1,
        "allOf": [{"properties": {"a": {"oneOf": [{"type": "string", "not": {}}]}}}],
        "properties": {"b": {"type": "array", "uniqueItems": true, "items": {"type": "integer"}}}
    });
    let once = openai_compatible_schema(&schema);
    assert_eq!(openai_compatible_schema(&once), once);
}

#[test]
fn strict_support_table() {
    let cases: &[(Value, bool)] = &[
        (json!({}), true),
        (json!(true), true),
        (json!("object"), true),
        (json!({"type": "string"}), true),
        (json!({"type": "object"}), false),
        (json!({"type": "object", "properties": {}}), false),
        (
            json!({"type": ["object", "null"], "properties": {"x": {"type": "string"}}}),
            true,
        ),
        (json!({"type": ["object", "null"]}), false),
        (
            json!({"type": "object", "properties": {"x": {}}, "additionalProperties": {"type": "string"}}),
            false,
        ),
        (
            json!({"type": "object", "properties": {"x": {}}, "additionalProperties": true}),
            false,
        ),
        (
            json!({"type": "object", "properties": {"x": {}}, "additionalProperties": false}),
            true,
        ),
        // A non-boolean, non-object additionalProperties is not rejected.
        (
            json!({"type": "object", "properties": {"x": {}}, "additionalProperties": "false"}),
            true,
        ),
        // Rejection propagates from nested positions.
        (
            json!({"anyOf": [{"type": "string"}, {"type": "object"}]}),
            false,
        ),
        (json!({"type": "array", "items": {"type": "object"}}), false),
        (
            json!({"type": "object", "properties": {"child": {"type": "object"}}}),
            false,
        ),
    ];
    for (schema, expected) in cases {
        assert_eq!(schema_supports_strict(schema), *expected, "{schema}");
    }
}

#[test]
fn make_nullable_all_shapes_and_idempotence() {
    assert_eq!(
        make_schema_nullable(json!({"type": "string", "minLength": 1})),
        json!({"type": ["string", "null"], "minLength": 1})
    );
    assert_eq!(
        make_schema_nullable(json!({"type": "null"})),
        json!({"type": "null"})
    );
    assert_eq!(
        make_schema_nullable(json!({"type": ["string", "integer"]})),
        json!({"type": ["string", "integer", "null"]})
    );
    assert_eq!(
        make_schema_nullable(json!({"type": ["string", "null"]})),
        json!({"type": ["string", "null"]})
    );
    assert_eq!(
        make_schema_nullable(json!({"anyOf": [{"type": "string"}]})),
        json!({"anyOf": [{"type": "string"}, {"type": "null"}]})
    );
    assert_eq!(
        make_schema_nullable(json!({"description": "untyped"})),
        json!({"anyOf": [{"description": "untyped"}, {"type": "null"}]})
    );
    assert_eq!(
        make_schema_nullable(json!(true)),
        json!({"anyOf": [true, {"type": "null"}]})
    );
    for schema in [
        json!({"type": "string"}),
        json!({"type": ["string"]}),
        json!({"anyOf": [{"type": "string"}]}),
    ] {
        let once = make_schema_nullable(schema);
        assert_eq!(make_schema_nullable(once.clone()), once, "idempotent");
    }
}

#[test]
fn strict_normalize_format_table() {
    for format in [
        "date-time",
        "time",
        "date",
        "duration",
        "email",
        "hostname",
        "ipv4",
        "ipv6",
        "uuid",
    ] {
        let normalized = strict_normalize_schema(&json!({"type": "string", "format": format}));
        assert_eq!(normalized["format"], json!(format), "{format} kept");
    }
    for format in ["uri", "regex", "int32", "byte", "password", ""] {
        let normalized = strict_normalize_schema(&json!({"type": "string", "format": format}));
        assert!(normalized.get("format").is_none(), "{format:?} stripped");
    }
    // A non-string format value is stripped too.
    let normalized = strict_normalize_schema(&json!({"type": "string", "format": 7}));
    assert!(normalized.get("format").is_none());
}

#[test]
fn strict_normalize_required_sorting_and_additional_properties() {
    let normalized = strict_normalize_schema(&json!({
        "type": "object",
        "additionalProperties": true,
        "properties": {
            "zeta": {"type": "string"},
            "alpha": {"type": "integer"},
            "mid": {"anyOf": [{"type": "boolean"}]}
        },
        "required": ["zeta"]
    }));
    assert_eq!(normalized["required"], json!(["alpha", "mid", "zeta"]));
    assert_eq!(normalized["additionalProperties"], json!(false));
    assert_eq!(normalized["properties"]["zeta"], json!({"type": "string"}));
    assert_eq!(
        normalized["properties"]["alpha"],
        json!({"type": ["integer", "null"]})
    );
    assert_eq!(
        normalized["properties"]["mid"],
        json!({"anyOf": [{"type": "boolean"}, {"type": "null"}]})
    );
}

#[test]
fn strict_normalize_object_without_properties_and_untyped_properties() {
    let bare = strict_normalize_schema(&json!({"type": "object"}));
    assert_eq!(
        bare,
        json!({"type": "object", "additionalProperties": false})
    );
    let untyped = strict_normalize_schema(&json!({
        "properties": {"x": {"type": "string"}}
    }));
    assert_eq!(untyped["additionalProperties"], json!(false));
    assert_eq!(untyped["required"], json!(["x"]));
    assert_eq!(
        untyped["properties"]["x"],
        json!({"type": ["string", "null"]})
    );
    // Non-object roots pass through.
    assert_eq!(strict_normalize_schema(&json!(true)), json!(true));
    assert_eq!(
        strict_normalize_schema(
            &json!({"type": "array", "items": {"type": "object", "properties": {"x": {"type": "string"}}}})
        )["items"]["additionalProperties"],
        json!(false)
    );
}

#[test]
fn strict_normalize_is_idempotent() {
    let schema = json!({
        "type": "object",
        "properties": {
            "name": {"type": "string", "format": "uri"},
            "child": {
                "type": "object",
                "properties": {"leaf": {"type": "integer"}},
                "required": []
            },
            "tags": {"type": "array", "items": {"type": "string", "format": "uuid"}}
        },
        "required": ["name"]
    });
    let once = strict_normalize_schema(&schema);
    assert_eq!(strict_normalize_schema(&once), once);
    assert!(schema_supports_strict(&once));
}

// ---------------------------------------------------------------------------
// Reasoning effort ladders
// ---------------------------------------------------------------------------

#[test]
fn canonical_effort_table_and_rejections() {
    for effort in ["none", "minimal", "low", "medium", "high", "xhigh", "max"] {
        assert_eq!(canonical_reasoning_effort(effort), Some(effort));
        assert_eq!(
            canonical_reasoning_effort(&format!("  {}  ", effort.to_ascii_uppercase())),
            Some(effort),
            "trim + case for {effort}"
        );
    }
    for rejected in [
        "",
        "swarm",
        "swarm-deep",
        "x-high",
        "extra-high",
        "med",
        "maximum",
        "high effort",
        "0",
    ] {
        assert_eq!(canonical_reasoning_effort(rejected), None, "{rejected:?}");
    }
}

#[test]
fn strongest_selectable_skips_swarms_and_unknowns_block() {
    assert_eq!(
        strongest_selectable_effort(&["low", "high", "swarm", "swarm-deep"]),
        Some("high")
    );
    assert_eq!(strongest_selectable_effort(&["swarm", "swarm-deep"]), None);
    assert_eq!(strongest_selectable_effort(&[]), None);
    assert_eq!(strongest_selectable_effort(&["HIGH"]), Some("high"));
    // The scan takes the last non-swarm rung as-is: an unknown rung there
    // yields None rather than silently stepping down to a known one.
    assert_eq!(strongest_selectable_effort(&["high", "bogus"]), None);
    assert_eq!(strongest_selectable_effort(&["bogus", "low"]), Some("low"));
}

#[test]
fn strongest_within_ceiling_rules() {
    let ladder = [
        "none",
        "low",
        "medium",
        "high",
        "xhigh",
        "swarm",
        "swarm-deep",
    ];
    assert_eq!(strongest_effort_within(&ladder, "high"), Some("high"));
    assert_eq!(strongest_effort_within(&ladder, " HIGH "), Some("high"));
    assert_eq!(strongest_effort_within(&ladder, "none"), Some("none"));
    // Ceilings that are not ordinary rungs of this ladder give None.
    assert_eq!(strongest_effort_within(&ladder, "max"), None);
    assert_eq!(strongest_effort_within(&ladder, "swarm"), None);
    assert_eq!(strongest_effort_within(&ladder, "bogus"), None);
    assert_eq!(strongest_effort_within(&[], "high"), None);
    // A swarm rung below the ceiling is skipped, not selected.
    assert_eq!(
        strongest_effort_within(&["low", "swarm", "high"], "high"),
        Some("high")
    );
}

#[test]
fn next_effort_index_steps_and_clamps() {
    let ladder = ["none", "low", "high", "max", "swarm", "swarm-deep"];
    assert_eq!(next_effort_index(&ladder, Some("low"), 1), Some(2));
    assert_eq!(next_effort_index(&ladder, Some("low"), -1), Some(0));
    assert_eq!(next_effort_index(&ladder, Some("none"), -1), Some(0));
    assert_eq!(next_effort_index(&ladder, Some("swarm-deep"), 1), Some(5));
    assert_eq!(next_effort_index(&ladder, Some("high"), 0), Some(2));
    assert_eq!(next_effort_index(&ladder, Some(" HIGH "), 1), Some(3));
    // From a known swarm rung, stepping down lands on the strongest
    // ordinary rung.
    assert_eq!(next_effort_index(&ladder, Some("swarm"), -1), Some(3));
}

#[test]
fn next_effort_index_unknown_current_anchors_at_strongest_ordinary() {
    let ladder = ["none", "low", "high", "max", "swarm", "swarm-deep"];
    for current in [None, Some("bogus"), Some("")] {
        // Stepping up from unknown never invents a swarm selection.
        assert_eq!(
            next_effort_index(&ladder, current, 1),
            Some(3),
            "{current:?}"
        );
        assert_eq!(
            next_effort_index(&ladder, current, 0),
            Some(3),
            "{current:?}"
        );
        // Stepping down is a deliberate move below the strongest rung.
        assert_eq!(
            next_effort_index(&ladder, current, -1),
            Some(2),
            "{current:?}"
        );
    }
    assert_eq!(next_effort_index(&[], None, 1), None);
    assert_eq!(next_effort_index(&["swarm", "swarm-deep"], None, 1), None);
    assert_eq!(next_effort_index(&["low"], None, 1), Some(0));
    assert_eq!(next_effort_index(&["low"], None, -1), Some(0));
}

// ---------------------------------------------------------------------------
// Model-id parsing
// ---------------------------------------------------------------------------

#[test]
fn model_id_long_context_suffix_edges() {
    assert_eq!(model_id::strip_long_context_suffix("[1m]"), "");
    assert_eq!(
        model_id::strip_long_context_suffix("model[1m][1m]"),
        "model[1m]"
    );
    assert_eq!(
        model_id::strip_long_context_suffix("model[1M]"),
        "model[1M]"
    );
    assert_eq!(
        model_id::strip_long_context_suffix("mo[1m]del"),
        "mo[1m]del"
    );
    assert_eq!(model_id::split_long_context("[1m]"), ("", true));
    assert_eq!(model_id::split_long_context(""), ("", false));
}

#[test]
fn model_id_canonical_normalization_edges() {
    assert_eq!(model_id::canonical("\t Model-X[1M]\n"), "model-x");
    assert_eq!(model_id::canonical(""), "");
    assert_eq!(model_id::canonical("   "), "");
    // ASCII-only lowering: non-ASCII letters are left alone.
    assert_eq!(model_id::canonical("ÄBC"), "Äbc");
    // Canonical form is a fixed point.
    let once = model_id::canonical(" Vendor/Model-X[1m] ");
    assert_eq!(model_id::canonical(&once), once);
}

#[test]
fn model_id_date_suffix_edges() {
    assert_eq!(model_id::strip_date_suffix("model-99999999"), "model");
    assert_eq!(
        model_id::strip_date_suffix("model-2025100"),
        "model-2025100"
    );
    assert_eq!(
        model_id::strip_date_suffix("model-202510011"),
        "model-202510011"
    );
    assert_eq!(
        model_id::strip_date_suffix("model-2025100a"),
        "model-2025100a"
    );
    assert_eq!(model_id::strip_date_suffix("-20251001"), "");
    assert_eq!(model_id::strip_date_suffix("20251001"), "20251001");
    assert_eq!(model_id::strip_date_suffix("a-b-20251001"), "a-b");
    assert_eq!(model_id::strip_date_suffix(""), "");
}

#[test]
fn model_id_slash_base_edges() {
    assert_eq!(model_id::slash_base("a/b/c"), "c");
    assert_eq!(model_id::slash_base("a/"), "");
    assert_eq!(model_id::slash_base("/a"), "a");
    assert_eq!(model_id::slash_base("//"), "");
    assert_eq!(model_id::slash_base(""), "");
    assert_eq!(model_id::slash_base("no-slash"), "no-slash");
}

#[test]
fn model_id_known_matching_asymmetry() {
    let known = ["model-x", "model-y[1m]"];
    assert!(model_id::matches_known_model(" model-x ", &known));
    assert!(model_id::matches_known_model("MODEL-X[1m]", &known));
    assert!(model_id::matches_known_model("model-y[1m]", &known));
    // The tolerance is one-way: a bare probe does not match a known entry
    // that explicitly carries the suffix.
    assert!(!model_id::matches_known_model("model-y", &known));
    assert!(!model_id::matches_known_model("model-x", &[]));
    assert!(!model_id::matches_known_model("", &known));
}

// ---------------------------------------------------------------------------
// Pricing
// ---------------------------------------------------------------------------

#[test]
fn token_price_parsing_edges() {
    let parse = |prompt: Option<&str>, completion: Option<&str>, cache: Option<&str>| {
        openrouter_pricing_from_token_prices(
            prompt,
            completion,
            cache,
            RouteCostSource::Heuristic,
            RouteCostConfidence::Low,
            None,
        )
    };
    let zero = parse(Some("0"), Some("0.0"), Some("0")).unwrap();
    assert_eq!(zero.input_price_per_mtok_micros, Some(0));
    assert_eq!(zero.output_price_per_mtok_micros, Some(0));
    assert_eq!(zero.cache_read_price_per_mtok_micros, Some(0));
    assert_eq!(zero.billing_kind, RouteBillingKind::Metered);

    let scientific = parse(Some(" 1e-6 "), Some("2.5e-6"), None).unwrap();
    assert_eq!(scientific.input_price_per_mtok_micros, Some(1_000_000));
    assert_eq!(scientific.output_price_per_mtok_micros, Some(2_500_000));
    assert_eq!(scientific.cache_read_price_per_mtok_micros, None);

    // Missing or unparsable prompt/completion kills the estimate; an
    // unparsable cache price only drops the cache figure.
    assert!(parse(None, Some("1"), None).is_none());
    assert!(parse(Some("1"), None, None).is_none());
    assert!(parse(Some("free"), Some("1"), None).is_none());
    assert!(parse(Some(""), Some("1"), None).is_none());
    let bad_cache = parse(Some("0.000001"), Some("0.000002"), Some("n/a")).unwrap();
    assert_eq!(bad_cache.cache_read_price_per_mtok_micros, None);
    assert_eq!(bad_cache.input_price_per_mtok_micros, Some(1_000_000));
}

#[test]
fn api_pricing_unknown_and_case_sensitive_models() {
    assert!(anthropic_api_pricing("model-x").is_none());
    assert!(anthropic_api_pricing("").is_none());
    assert!(openai_api_pricing("model-x").is_none());
    assert!(openai_api_pricing("").is_none());
    // Exact-match tables: case variants are unknown, not normalized.
    let known = anthropic_api_pricing("claude-haiku-4-5").unwrap();
    assert!(anthropic_api_pricing("Claude-Haiku-4-5").is_none());
    assert_eq!(known.input_price_per_mtok_micros, Some(1_000_000));
    // A dated id only prices when the table lists that exact date.
    assert!(anthropic_api_pricing("claude-sonnet-4-20250514").is_some());
    assert!(anthropic_api_pricing("claude-sonnet-4-20250101").is_none());
}

#[test]
fn api_pricing_tier_spelling_and_fallbacks() {
    let standard = anthropic_api_pricing("claude-opus-4-6").unwrap();
    for tier in ["auto", "AUTO", " priority ", "Priority"] {
        let fast = anthropic_api_pricing_with_tier("claude-opus-4-6", Some(tier)).unwrap();
        assert!(
            fast.input_price_per_mtok_micros > standard.input_price_per_mtok_micros,
            "{tier}"
        );
    }
    for tier in ["flex", "standard", "", "bogus"] {
        assert_eq!(
            anthropic_api_pricing_with_tier("claude-opus-4-6", Some(tier)),
            Some(standard.clone()),
            "{tier:?} falls back to standard"
        );
    }
    // Fast tier on a model without fast pricing: standard rates.
    assert_eq!(
        anthropic_api_pricing_with_tier("claude-haiku-4-5", Some("auto")),
        anthropic_api_pricing("claude-haiku-4-5")
    );
    // The long-context suffix composes with tiers.
    assert_eq!(
        anthropic_api_pricing_with_tier("claude-opus-4-6[1m]", Some("auto")),
        anthropic_api_pricing_with_tier("claude-opus-4-6", Some("auto"))
    );

    let openai_standard = openai_api_pricing("gpt-5.4").unwrap();
    assert_eq!(
        openai_api_pricing_with_tier("gpt-5.4", Some(" PRIORITY ")),
        openai_api_pricing_with_tier("gpt-5.4", Some("priority"))
    );
    assert_eq!(
        openai_api_pricing_with_tier("gpt-5.4", Some("auto")),
        Some(openai_standard)
    );
    assert!(openai_api_pricing_with_tier("model-x", Some("priority")).is_none());
    // Flex pro pricing has no cache-read figure.
    let flex_pro = openai_api_pricing_with_tier("gpt-5.5-pro", Some("flex")).unwrap();
    assert_eq!(flex_pro.cache_read_price_per_mtok_micros, None);
}

#[test]
fn subscription_pricing_branches() {
    let max = anthropic_oauth_pricing("claude-sonnet-4-6", Some(" Max "));
    assert_eq!(max.billing_kind, RouteBillingKind::Subscription);
    assert_eq!(max.monthly_price_micros, Some(100_000_000));
    assert_eq!(max.source, RouteCostSource::RuntimePlan);
    assert_eq!(max.confidence, RouteCostConfidence::Medium);
    // Reference cost amortizes over the default 1000 requests.
    assert_eq!(max.estimated_reference_cost_micros, Some(100_000));

    let pro = anthropic_oauth_pricing("claude-sonnet-4-6", Some("pro"));
    assert_eq!(pro.monthly_price_micros, Some(20_000_000));
    let pro_1m = anthropic_oauth_pricing("claude-sonnet-4-6[1m]", Some("pro"));
    assert!(pro_1m.note.unwrap().contains("extra usage"));

    let other = anthropic_oauth_pricing("claude-sonnet-4-6", Some("team"));
    assert_eq!(other.confidence, RouteCostConfidence::Low);
    assert_eq!(other.monthly_price_micros, Some(20_000_000));

    // No detected plan: opus implies the higher tier, others the lower.
    let opus_unknown = anthropic_oauth_pricing("claude-opus-4-6", None);
    assert_eq!(opus_unknown.monthly_price_micros, Some(100_000_000));
    assert_eq!(opus_unknown.source, RouteCostSource::PublicPlanPricing);
    let plain_unknown = anthropic_oauth_pricing("claude-sonnet-4-6", None);
    assert_eq!(plain_unknown.monthly_price_micros, Some(20_000_000));

    let oauth_pro = openai_oauth_pricing("gpt-5.4");
    assert_eq!(oauth_pro.monthly_price_micros, Some(200_000_000));
    let oauth_plain = openai_oauth_pricing("gpt-5.4-mini");
    assert_eq!(oauth_plain.monthly_price_micros, Some(20_000_000));
}

#[test]
fn copilot_pricing_branches() {
    let standard = copilot_pricing("model-x", false);
    assert_eq!(standard.billing_kind, RouteBillingKind::IncludedQuota);
    assert_eq!(standard.monthly_price_micros, Some(10_000_000));
    assert_eq!(standard.included_requests_per_month, Some(300));
    assert_eq!(
        standard.estimated_reference_cost_micros,
        Some(10_000_000 / 300)
    );
    assert_eq!(standard.confidence, RouteCostConfidence::Medium);

    let premium = copilot_pricing("claude-opus-4-6", false);
    assert_eq!(premium.monthly_price_micros, Some(39_000_000));
    assert_eq!(premium.included_requests_per_month, Some(1_500));
    assert_eq!(
        premium.estimated_reference_cost_micros,
        Some(39_000_000 / 1_500)
    );
}

#[test]
fn cheapness_estimate_constructors_and_serde_shape() {
    let metered = RouteCheapnessEstimate::metered(
        RouteCostSource::PublicApiPricing,
        RouteCostConfidence::Exact,
        2_000_000,
        10_000_000,
        None,
        None::<String>,
    );
    // Reference task: 25k input + 5k output tokens.
    assert_eq!(metered.reference_input_tokens, 25_000);
    assert_eq!(metered.reference_output_tokens, 5_000);
    assert_eq!(metered.estimated_reference_cost_micros, Some(100_000));
    assert_eq!(metered.monthly_price_micros, None);

    let subscription = RouteCheapnessEstimate::subscription(
        RouteCostSource::RuntimePlan,
        RouteCostConfidence::Medium,
        30_000_000,
        Some(300),
        Some("plan".to_string()),
    );
    assert_eq!(subscription.estimated_reference_cost_micros, Some(100_000));
    assert_eq!(subscription.input_price_per_mtok_micros, None);

    let unknown = RouteCheapnessEstimate::unknown();
    assert_eq!(unknown.billing_kind, RouteBillingKind::Unknown);
    assert_eq!(unknown.estimated_reference_cost_micros, None);
    assert_eq!(unknown.note, None);

    // None fields are omitted on the wire; round-trip is lossless.
    let encoded = serde_json::to_value(&metered).unwrap();
    assert!(encoded.get("monthly_price_micros").is_none());
    assert!(encoded.get("cache_read_price_per_mtok_micros").is_none());
    assert_eq!(encoded["billing_kind"], json!("metered"));
    let decoded: RouteCheapnessEstimate = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, metered);
}

// ---------------------------------------------------------------------------
// Schema memo + fingerprints
// ---------------------------------------------------------------------------

fn fingerprint_of(build: impl FnOnce(&mut SchemaFingerprint)) -> SchemaFingerprint {
    let mut fingerprint = SchemaFingerprint::new("depth-test/v1");
    build(&mut fingerprint);
    fingerprint
}

#[test]
fn memo_distinguishes_json_types_and_number_representations() {
    let memo: SchemaMemo<u64> = SchemaMemo::new(64, 1_000_000);
    let builds = AtomicUsize::new(0);
    let value_for = |value: Value| {
        let fingerprint = fingerprint_of(|fp| fp.write_value(&value));
        memo.get_or_build(&fingerprint, || {
            builds.fetch_add(1, Ordering::SeqCst) as u64
        })
    };
    let distinct = [
        value_for(json!(1)),
        value_for(json!("1")),
        value_for(json!(true)),
        value_for(json!([1])),
        value_for(json!({"a": 1})),
        value_for(json!(null)),
        value_for(json!(1.0)),
        value_for(json!(-1)),
    ];
    let unique: HashSet<u64> = distinct.iter().copied().collect();
    assert_eq!(unique.len(), distinct.len(), "each shape builds separately");
    // Repeating an earlier shape hits instead of rebuilding.
    assert_eq!(value_for(json!(1)), distinct[0]);
    assert_eq!(builds.load(Ordering::SeqCst), distinct.len());
}

#[test]
fn memo_namespace_and_field_boundaries_separate_keys() {
    let memo: SchemaMemo<&'static str> = SchemaMemo::new(64, 1_000_000);
    let builds = AtomicUsize::new(0);
    let run = |fingerprint: SchemaFingerprint| {
        memo.get_or_build(&fingerprint, || {
            builds.fetch_add(1, Ordering::SeqCst);
            "built"
        })
    };
    run(fingerprint_of(|fp| {
        fp.write_str("ab");
        fp.write_str("c");
    }));
    run(fingerprint_of(|fp| {
        fp.write_str("a");
        fp.write_str("bc");
    }));
    let mut other_namespace = SchemaFingerprint::new("depth-test/v2");
    other_namespace.write_str("ab");
    other_namespace.write_str("c");
    run(other_namespace);
    run(fingerprint_of(|fp| {
        fp.write_bool(true);
    }));
    run(fingerprint_of(|fp| {
        fp.write_usize(1);
    }));
    assert_eq!(builds.load(Ordering::SeqCst), 5, "no accidental sharing");
}

#[test]
fn fingerprint_input_bytes_counts_string_payloads_only() {
    let mut fingerprint = SchemaFingerprint::new("ns");
    assert_eq!(fingerprint.input_bytes(), 2);
    fingerprint.write_str("abcd");
    assert_eq!(fingerprint.input_bytes(), 6);
    fingerprint.write_bool(true);
    fingerprint.write_usize(12345);
    assert_eq!(fingerprint.input_bytes(), 6, "scalars add no payload bytes");
    fingerprint.write_value(&json!({"key": "value", "n": 3}));
    assert_eq!(fingerprint.input_bytes(), 6 + 3 + 5 + 1);
    let tool = ToolDefinition {
        name: "read".into(),
        description: "reads".into(),
        input_schema: json!({"type": "object"}),
    };
    let mut with_tools = SchemaFingerprint::new("");
    with_tools.write_tools(&[tool]);
    assert_eq!(with_tools.input_bytes(), 4 + 5 + 4 + 6);
}

#[test]
fn memo_capacity_zero_and_input_cap_boundary() {
    let builds = AtomicUsize::new(0);
    let fingerprint = fingerprint_of(|fp| fp.write_str("payload"));
    let bytes = fingerprint.input_bytes();

    let uncached: SchemaMemo<u64> = SchemaMemo::new(0, usize::MAX);
    for expected in 0..3 {
        assert_eq!(
            uncached.get_or_build(&fingerprint, || {
                builds.fetch_add(1, Ordering::SeqCst) as u64
            }),
            expected,
            "capacity 0 rebuilds every time"
        );
    }

    // Exactly at the input cap: stored. One byte over: built, not stored.
    let at_cap: SchemaMemo<u64> = SchemaMemo::new(4, bytes);
    let first = at_cap.get_or_build(&fingerprint, || 1);
    assert_eq!(at_cap.get_or_build(&fingerprint, || 2), first);
    let over_cap: SchemaMemo<u64> = SchemaMemo::new(4, bytes - 1);
    assert_eq!(over_cap.get_or_build(&fingerprint, || 1), 1);
    assert_eq!(over_cap.get_or_build(&fingerprint, || 2), 2);
}

#[test]
fn memo_returned_value_mutation_does_not_poison_cache() {
    let memo: SchemaMemo<Vec<String>> = SchemaMemo::new(4, 1_000_000);
    let fingerprint = fingerprint_of(|fp| fp.write_str("tools"));
    let mut first = memo.get_or_build(&fingerprint, || vec!["a".to_string()]);
    first.push("mutated".to_string());
    first[0].push_str("-changed");
    assert_eq!(
        memo.get_or_build(&fingerprint, || vec!["rebuilt".to_string()]),
        vec!["a".to_string()]
    );
}

#[test]
fn memo_cloned_fingerprint_hits_same_entry() {
    let memo: SchemaMemo<u64> = SchemaMemo::new(4, 1_000_000);
    let fingerprint = fingerprint_of(|fp| fp.write_value(&json!({"x": [1, 2]})));
    assert_eq!(memo.get_or_build(&fingerprint, || 7), 7);
    assert_eq!(memo.get_or_build(&fingerprint.clone(), || 8), 7);
}

#[test]
fn stable_hashes_are_deterministic_and_boundary_sensitive() {
    assert_eq!(stable_hash_str("hello"), stable_hash_str("hello"));
    assert_ne!(stable_hash_str("hello"), stable_hash_str("hellp"));
    assert_ne!(stable_hash_str(""), stable_hash_str("a"));
    assert_ne!(
        stable_hash_json(&("ab", "c")),
        stable_hash_json(&("a", "bc")),
        "tuple boundaries matter"
    );
    assert_ne!(stable_hash_json(&1), stable_hash_json(&"1"));
    assert_ne!(
        stable_hash_json(&json!([1, 2])),
        stable_hash_json(&json!([2, 1]))
    );
    assert_eq!(
        stable_hash_json(&json!({"a": 1, "b": 2})),
        stable_hash_json(&json!({"b": 2, "a": 1})),
        "object key order canonicalizes in serialization"
    );
}

// ---------------------------------------------------------------------------
// Request dedup fingerprints + in-flight serialization
// ---------------------------------------------------------------------------

fn sample_tool(name: &str) -> ToolDefinition {
    ToolDefinition {
        name: name.into(),
        description: format!("{name} tool"),
        input_schema: json!({"type": "object"}),
    }
}

#[test]
fn request_fingerprint_sensitivity_to_each_input() {
    let tools = vec![sample_tool("read")];
    let mut messages = vec![Message::user("hello")];
    messages[0].timestamp = None;
    let base = request_dedup::request_fingerprint("route-a", "model-x", "sys", &tools, &messages);
    assert_eq!(
        base,
        request_dedup::request_fingerprint("route-a", "model-x", "sys", &tools, &messages)
    );
    for changed in [
        request_dedup::request_fingerprint("route-b", "model-x", "sys", &tools, &messages),
        request_dedup::request_fingerprint("route-a", "model-y", "sys", &tools, &messages),
        request_dedup::request_fingerprint("route-a", "model-x", "sys2", &tools, &messages),
        request_dedup::request_fingerprint("route-a", "model-x", "sys", &[], &messages),
        request_dedup::request_fingerprint("route-a", "model-x", "sys", &tools, &[]),
    ] {
        assert_ne!(base, changed);
    }
    // Order of tools and messages is part of the request identity.
    let two_tools = vec![sample_tool("read"), sample_tool("write")];
    let reversed_tools = vec![sample_tool("write"), sample_tool("read")];
    assert_ne!(
        request_dedup::request_fingerprint("r", "m", "s", &two_tools, &messages),
        request_dedup::request_fingerprint("r", "m", "s", &reversed_tools, &messages)
    );
}

#[test]
fn request_fingerprint_split_matches_joined_at_edges() {
    let messages = vec![Message::user("hi")];
    for (static_part, dynamic) in [
        ("", ""),
        ("static", ""),
        ("", "dynamic"),
        ("line one\nline two", "time: 10:00"),
        ("héllo", "→ ✓"),
    ] {
        assert_eq!(
            request_dedup::request_fingerprint_split(
                "r",
                "m",
                static_part,
                dynamic,
                &[],
                &messages
            ),
            request_dedup::request_fingerprint(
                "r",
                "m",
                &format!("{static_part}\n{dynamic}"),
                &[],
                &messages
            ),
            "split {static_part:?} / {dynamic:?}"
        );
    }
}

#[tokio::test]
async fn dedup_same_fingerprint_serializes_until_guard_drops() {
    // Unique fingerprint so parallel tests cannot interfere.
    let fingerprint = 0xded0_0001_u64;
    let first = request_dedup::acquire(fingerprint).await;
    let waits_before = request_dedup::dedup_wait_count();
    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel();
    let waiter = tokio::spawn(async move {
        let _guard = request_dedup::acquire(fingerprint).await;
        let _ = done_tx.send(());
    });
    // Wait until the waiter has actually registered its wait (bounded
    // poll, not a fixed sleep: on a loaded runner the spawned task may
    // not be scheduled within any fixed window, and dropping `first`
    // before it registers would let it acquire uncontended).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while request_dedup::dedup_wait_count() <= waits_before {
        assert!(
            tokio::time::Instant::now() < deadline,
            "waiter never registered a dedup wait"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        done_rx.try_recv().is_err(),
        "identical request must not be in flight twice"
    );
    drop(first);
    tokio::time::timeout(Duration::from_secs(5), &mut done_rx)
        .await
        .expect("waiter proceeds after release")
        .unwrap();
    waiter.await.unwrap();
    assert!(request_dedup::dedup_wait_count() > waits_before);
}

#[tokio::test]
async fn dedup_distinct_fingerprints_do_not_block_each_other() {
    let first = request_dedup::acquire(0xded0_0002).await;
    let second = tokio::time::timeout(Duration::from_secs(5), request_dedup::acquire(0xded0_0003))
        .await
        .expect("distinct fingerprint acquires immediately");
    drop(second);
    drop(first);
    // Sequential re-acquire of a released fingerprint is immediate.
    let again = tokio::time::timeout(Duration::from_secs(5), request_dedup::acquire(0xded0_0002))
        .await
        .expect("released slot re-acquires");
    drop(again);
}

#[tokio::test]
async fn dedup_guard_stream_holds_slot_until_stream_dropped() {
    let fingerprint = 0xded0_0004_u64;
    let guard = request_dedup::acquire(fingerprint).await;
    let mut stream = request_dedup::guard_stream(event_stream(vec![message_end()]), guard);
    // Exhaust the stream; the slot is still held while the stream lives.
    while stream.next().await.is_some() {}
    let blocked = tokio::time::timeout(
        Duration::from_millis(50),
        request_dedup::acquire(fingerprint),
    )
    .await;
    assert!(
        blocked.is_err(),
        "exhausted-but-undropped stream holds slot"
    );
    drop(stream);
    let released =
        tokio::time::timeout(Duration::from_secs(5), request_dedup::acquire(fingerprint))
            .await
            .expect("dropping the stream frees the slot");
    drop(released);
}

// ---------------------------------------------------------------------------
// Attempt output tracking + backoff bounds
// ---------------------------------------------------------------------------

async fn attempt_saw_output(events: Vec<anyhow::Result<StreamEvent>>) -> bool {
    let (outer_tx, mut outer_rx) = tokio::sync::mpsc::channel::<anyhow::Result<StreamEvent>>(64);
    let (attempt_tx, guard) = track_attempt_output(outer_tx);
    let expected = events.len();
    for event in events {
        attempt_tx.send(event).await.unwrap();
    }
    drop(attempt_tx);
    let saw = guard.finish().await;
    let mut forwarded = 0;
    while outer_rx.try_recv().is_ok() {
        forwarded += 1;
    }
    assert_eq!(forwarded, expected, "every event forwarded in order");
    saw
}

#[tokio::test]
async fn attempt_tracker_replay_visible_event_table() {
    let visible = vec![
        StreamEvent::TextDelta("x".into()),
        StreamEvent::ToolUseStart {
            id: "a".into(),
            name: "read".into(),
        },
        StreamEvent::ToolInputDelta("{}".into()),
        StreamEvent::ToolUseEnd,
        StreamEvent::ToolUseSignature("sig".into()),
        StreamEvent::ToolResult {
            tool_use_id: "a".into(),
            content: "done".into(),
            is_error: false,
        },
        StreamEvent::GeneratedImage {
            id: "img".into(),
            path: "/tmp/x.png".into(),
            metadata_path: None,
            output_format: "png".into(),
            revised_prompt: None,
        },
        StreamEvent::ThinkingDelta("plan".into()),
        StreamEvent::ThinkingSignatureDelta("sig".into()),
        StreamEvent::OpenAIReasoning {
            id: "r1".into(),
            summary: vec!["s".into()],
            encrypted_content: None,
            status: None,
        },
        StreamEvent::MessageEnd { stop_reason: None },
        StreamEvent::Compaction {
            trigger: "auto".into(),
            pre_tokens: Some(10),
            openai_encrypted_content: None,
        },
        StreamEvent::NativeToolCall {
            request_id: "n1".into(),
            tool_name: "search".into(),
            input: json!({}),
        },
    ];
    for event in visible {
        assert!(
            attempt_saw_output(vec![Ok(event.clone())]).await,
            "{event:?} must count as replay-visible output"
        );
    }
}

#[tokio::test]
async fn attempt_tracker_status_event_table_and_errors() {
    let invisible = vec![
        StreamEvent::ThinkingStart,
        StreamEvent::ThinkingEnd,
        StreamEvent::ThinkingDone { duration_secs: 1.5 },
        StreamEvent::RetryRollback { attempt: 1, max: 3 },
        StreamEvent::TokenUsage {
            input_tokens: Some(1),
            output_tokens: None,
            cache_read_input_tokens: None,
            cache_creation_input_tokens: None,
        },
        StreamEvent::ConnectionType {
            connection: "https".into(),
        },
        StreamEvent::StatusDetail {
            detail: "connecting".into(),
        },
        StreamEvent::Error {
            message: "boom".into(),
            retry_after_secs: None,
        },
        StreamEvent::SessionId("session".into()),
        StreamEvent::UpstreamProvider {
            provider: "acme".into(),
        },
    ];
    for event in invisible {
        assert!(
            !attempt_saw_output(vec![Ok(event.clone())]).await,
            "{event:?} must not count as output"
        );
    }
    // Transport errors forward without counting as output; a later text
    // delta in the same attempt still counts.
    assert!(!attempt_saw_output(vec![Err(anyhow::anyhow!("reset"))]).await);
    assert!(
        attempt_saw_output(vec![
            Err(anyhow::anyhow!("reset")),
            Ok(StreamEvent::TextDelta("x".into())),
        ])
        .await
    );
    assert!(!attempt_saw_output(vec![]).await);
}

#[test]
fn attempt_backoff_bounds_at_edges() {
    for _ in 0..64 {
        // Attempt 0 and 1 both wait ~base (shift is attempt-1, clamped).
        for attempt in [0u32, 1] {
            let delay = retry_backoff_delay(attempt, 1_000).as_millis() as u64;
            assert!((800..=1_200).contains(&delay), "attempt {attempt}: {delay}");
        }
        let capped_shift = retry_backoff_delay(100, 1).as_millis() as u64;
        assert!(
            (52_428..=78_644).contains(&capped_shift),
            "shift clamps at 16: {capped_shift}"
        );
    }
    // Zero base still yields a positive delay; huge inputs saturate
    // instead of panicking.
    assert_eq!(retry_backoff_delay(3, 0), Duration::from_millis(1));
    assert!(retry_backoff_delay(u32::MAX, u64::MAX) >= Duration::from_millis(1));
}

// ---------------------------------------------------------------------------
// Fallback picking, route dedupe, selection helpers
// ---------------------------------------------------------------------------

fn route(model: &str, provider: &str, api_method: &str, available: bool) -> ModelRoute {
    ModelRoute {
        model: model.into(),
        provider: provider.into(),
        api_method: api_method.into(),
        available,
        detail: String::new(),
        cheapness: None,
    }
}

fn costed_route(model: &str, provider: &str, api_method: &str, micros: Option<u64>) -> ModelRoute {
    let mut route = route(model, provider, api_method, true);
    route.cheapness = micros.map(|cost| {
        RouteCheapnessEstimate::included_quota(
            RouteCostSource::Heuristic,
            RouteCostConfidence::Low,
            0,
            None,
            Some(cost),
            None::<String>,
        )
    });
    route
}

#[test]
fn fallback_pick_tier_order_and_availability() {
    // Same model on another provider (tier 0) beats a same-provider
    // sibling (tier 1), which beats cross-provider (tier 2).
    let routes = vec![
        route("model-x", "Acme", "method-a", true),
        route("model-z", "Globex", "method-a", true),
        route("model-y", "Acme", "method-a", true),
        route("model-x", "Globex", "method-b", true),
    ];
    let pick = pick_next_fallback_route(&routes, "model-x", "Acme", "method-a").unwrap();
    assert_eq!(pick, 3);
    // With the same-model route unavailable, the sibling wins.
    let mut routes = routes;
    routes[3].available = false;
    let pick = pick_next_fallback_route(&routes, "model-x", "Acme", "method-a").unwrap();
    assert_eq!(pick, 2);
    routes[2].available = false;
    let pick = pick_next_fallback_route(&routes, "model-x", "Acme", "method-a").unwrap();
    assert_eq!(pick, 1);
}

#[test]
fn fallback_pick_matching_is_case_and_space_tolerant() {
    let routes = vec![
        route(" Model-X ", "acme", "method-a", true),
        route("model-y", "ACME", "method-a", true),
    ];
    // The current route itself is never offered back, even spelled
    // differently; the sibling is.
    let pick = pick_next_fallback_route(&routes, "model-x", "Acme", "method-a").unwrap();
    assert_eq!(pick, 1);
    assert_eq!(pick_next_fallback_route(&[], "m", "p", "a"), None);
    let unavailable = vec![route("model-y", "Acme", "method-a", false)];
    assert_eq!(
        pick_next_fallback_route(&unavailable, "model-x", "Acme", "method-a"),
        None
    );
}

#[test]
fn fallback_pick_credential_failure_widens_exclusion() {
    let routes = vec![
        route("model-x", "Acme", "method-a", true),
        route("model-y", "Acme", "method-a", true),
        route("model-y", "Acme", "method-b", true),
        route("model-z", "Globex", "method-a", true),
    ];
    let options = FallbackPickOptions {
        credential_failure: true,
    };
    // Same credential sibling skipped; other method on same provider wins
    // over cross-provider.
    let pick =
        pick_next_fallback_route_with_options(&routes, "model-x", "Acme", "method-a", options)
            .unwrap();
    assert_eq!(pick, 2);
    // Unknown method + credential failure excludes the whole provider.
    let pick =
        pick_next_fallback_route_with_options(&routes, "model-x", "Acme", "", options).unwrap();
    assert_eq!(pick, 3);
    // Without the credential flag, the sibling is the pick.
    let pick = pick_next_fallback_route(&routes, "model-x", "Acme", "method-a").unwrap();
    assert_eq!(pick, 1);
}

#[test]
fn auto_pick_cost_exclusion_and_tiebreaks() {
    let routes = vec![
        costed_route("model-b", "Globex", "method-a", Some(100)),
        costed_route("model-a", "Acme", "method-b", Some(100)),
        costed_route("model-c", "Acme", "method-a", Some(100)),
        costed_route("model-d", "Acme", "method-a", None),
        costed_route("model-e", "Acme", "method-a", Some(0)),
    ];
    // Zero cost wins outright.
    assert_eq!(pick_auto_route(&routes, &HashSet::new()), Some(4));
    // Excluding it, equal costs tie-break by provider, then api method,
    // then model: Acme/method-a/model-c.
    let excluded: HashSet<String> = [routes[4].routable_id()].into_iter().collect();
    assert_eq!(pick_auto_route(&routes, &excluded), Some(2));
    // Unknown cost sorts after every known cost.
    let excluded: HashSet<String> = [
        routes[4].routable_id(),
        routes[2].routable_id(),
        routes[1].routable_id(),
        routes[0].routable_id(),
    ]
    .into_iter()
    .collect();
    assert_eq!(pick_auto_route(&routes, &excluded), Some(3));
    assert_eq!(pick_auto_route(&[], &HashSet::new()), None);
    let all_excluded: HashSet<String> = routes.iter().map(ModelRoute::routable_id).collect();
    assert_eq!(pick_auto_route(&routes, &all_excluded), None);
}

#[test]
fn routable_id_shapes() {
    assert_eq!(route("model-x", "Acme", "", true).routable_id(), "model-x");
    assert_eq!(
        route("model-x", "Acme", "current", true).routable_id(),
        "model-x"
    );
    assert_eq!(
        route("model-x", "Acme", "unknown", true).routable_id(),
        "model-x"
    );
    assert_eq!(
        route("model-x", "Acme", "openai-compatible", true).routable_id(),
        "model-x"
    );
    assert_eq!(
        route("model-x", "Acme", "openai-compatible:acme", true).routable_id(),
        "acme:model-x"
    );
    assert_eq!(
        route("model-x", "Acme", "method-a", true).routable_id(),
        "method-a:model-x"
    );
}

#[test]
fn dedupe_routes_identity_and_profile_preference() {
    // Exact duplicates collapse to the first occurrence.
    let mut first = route("model-x", "Acme", "method-a", true);
    first.detail = "first".into();
    let mut second = route("model-x", "Acme", "method-a", true);
    second.detail = "second".into();
    let deduped = dedupe_model_routes(vec![first, second]);
    assert_eq!(deduped.len(), 1);
    assert_eq!(deduped[0].detail, "first");

    // Generic vs profile-scoped transport: the profile route wins in
    // either arrival order.
    for routes in [
        vec![
            route("model-x", "Acme", "openai-compatible", true),
            route("model-x", "Acme", "openai-compatible:acme", true),
        ],
        vec![
            route("model-x", "Acme", "openai-compatible:acme", true),
            route("model-x", "Acme", "openai-compatible", true),
        ],
    ] {
        let deduped = dedupe_model_routes(routes);
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].api_method, "openai-compatible:acme");
    }

    // Different auth methods, providers, or models are distinct routes;
    // original order is preserved.
    let deduped = dedupe_model_routes(vec![
        route("model-x", "Acme", "method-a", true),
        route("model-x", "Acme", "method-b", true),
        route("model-x", "Globex", "method-a", true),
        route("model-y", "Acme", "method-a", true),
    ]);
    assert_eq!(deduped.len(), 4);
    assert_eq!(deduped[0].api_method, "method-a");
    assert_eq!(deduped[3].model, "model-y");
    assert!(dedupe_model_routes(vec![]).is_empty());
}

#[test]
fn provider_hint_key_label_round_trip() {
    let providers = [
        ActiveProvider::Claude,
        ActiveProvider::OpenAI,
        ActiveProvider::Copilot,
        ActiveProvider::Antigravity,
        ActiveProvider::Gemini,
        ActiveProvider::Cursor,
        ActiveProvider::Bedrock,
        ActiveProvider::OpenRouter,
        ActiveProvider::Muse,
    ];
    let mut labels = HashSet::new();
    for provider in providers {
        assert_eq!(parse_provider_hint(provider_key(provider)), Some(provider));
        assert_eq!(
            provider_from_model_key(provider_key(provider)),
            Some(provider)
        );
        assert!(labels.insert(provider_label(provider)), "labels distinct");
    }
    assert_eq!(
        parse_provider_hint("  CLAUDE "),
        Some(ActiveProvider::Claude)
    );
    assert_eq!(parse_provider_hint("acme"), None);
    assert_eq!(parse_provider_hint(""), None);
    // Model keys are exact: case variants do not parse.
    assert_eq!(provider_from_model_key("Claude"), None);
    assert_eq!(
        provider_from_model_key("claude-oauth"),
        Some(ActiveProvider::Claude)
    );
}

#[test]
fn fallback_sequence_starts_with_active_and_has_no_duplicates() {
    for provider in [
        ActiveProvider::Claude,
        ActiveProvider::OpenAI,
        ActiveProvider::Copilot,
        ActiveProvider::Antigravity,
        ActiveProvider::Gemini,
        ActiveProvider::Cursor,
        ActiveProvider::Bedrock,
        ActiveProvider::OpenRouter,
        ActiveProvider::Muse,
    ] {
        let sequence = fallback_sequence(provider);
        assert_eq!(sequence.first(), Some(&provider));
        let unique: HashSet<String> = sequence.iter().map(|p| format!("{p:?}")).collect();
        assert_eq!(
            unique.len(),
            sequence.len(),
            "no duplicates for {provider:?}"
        );
    }
}

#[test]
fn explicit_provider_prefix_longest_match_and_case() {
    assert_eq!(
        explicit_model_provider_prefix("claude-api:model-x"),
        Some((ActiveProvider::Claude, "claude-api:", "model-x"))
    );
    assert_eq!(
        explicit_model_provider_prefix("claude:model-x"),
        Some((ActiveProvider::Claude, "claude:", "model-x"))
    );
    assert_eq!(
        explicit_model_provider_prefix("openai:model-x"),
        Some((ActiveProvider::OpenAI, "openai:", "model-x"))
    );
    // Empty remainder still parses; unknown or case-mismatched prefixes
    // do not.
    assert_eq!(
        explicit_model_provider_prefix("claude:"),
        Some((ActiveProvider::Claude, "claude:", ""))
    );
    assert_eq!(explicit_model_provider_prefix("acme:model-x"), None);
    assert_eq!(explicit_model_provider_prefix("Claude:model-x"), None);
    assert_eq!(explicit_model_provider_prefix("model-x"), None);
    assert_eq!(explicit_model_provider_prefix(""), None);
}

#[test]
fn task_kind_classification_precedence_and_length_edges() {
    use TaskKind::*;
    assert_eq!(
        classify_text("find the xss vulnerability"),
        SecurityAnalysis
    );
    // Security beats debugging; debugging beats architecture.
    assert_eq!(
        classify_text("stack trace from the exploit"),
        SecurityAnalysis
    );
    assert_eq!(
        classify_text("architecture question: why does it fail with error: x"),
        Debugging
    );
    assert_eq!(
        classify_text("design doc for the migration"),
        ComplexReasoning
    );
    assert_eq!(classify_text("audit the repo, all files"), LargeContext);
    assert_eq!(classify_text("implement a parser"), CodeGeneration);
    assert_eq!(classify_text("what is a monad?"), SimpleQuestion);
    assert_eq!(classify_text("run the test suite"), FastToolUse);
    assert_eq!(classify_text(""), SimpleQuestion);
    // Length alone: >4000 chars is complex reasoning, exactly 4000 is not.
    assert_eq!(classify_text(&"a".repeat(4_001)), ComplexReasoning);
    assert_eq!(classify_text(&"a".repeat(4_000)), FastToolUse);
    assert_eq!(classify_text(&"a".repeat(199)), SimpleQuestion);
    assert_eq!(classify_text(&"a".repeat(200)), FastToolUse);
}

fn classify_text(text: &str) -> TaskKind {
    TaskKind::classify(text)
}

#[test]
fn task_kind_routing_properties() {
    use TaskKind::*;
    let kinds = [
        SimpleQuestion,
        CodeGeneration,
        ComplexReasoning,
        Debugging,
        SecurityAnalysis,
        LargeContext,
        FastToolUse,
    ];
    let labels: HashSet<&str> = kinds.iter().map(|kind| kind.as_str()).collect();
    assert_eq!(labels.len(), kinds.len());
    for kind in kinds {
        // Latency-sensitive kinds never demand a large context floor.
        if kind.is_latency_sensitive() {
            assert!(kind.min_context_window() <= 8_000, "{kind:?}");
            assert!(!kind.prefers_quality(), "{kind:?}");
        }
        if kind.needs_long_context() {
            assert!(kind.min_context_window() >= 100_000, "{kind:?}");
        }
    }
    assert_eq!(SimpleQuestion.min_context_window(), 0);
    assert_eq!(LargeContext.min_context_window(), 200_000);
}

#[test]
fn task_kind_score_model_context_floor_and_name_signals() {
    use TaskKind::*;
    // Unknown context is treated as satisfied; a known window below the
    // floor is heavily penalized.
    let unknown = ComplexReasoning.score_model("model-reason-x", None);
    let too_small = ComplexReasoning.score_model("model-reason-x", Some(8_000));
    assert_eq!(unknown - too_small, 5_000);
    // Reasoning-named beats fast-named for reasoning tasks, and the
    // reverse for latency-sensitive tasks.
    assert!(
        ComplexReasoning.score_model("model-reason-x", None)
            > ComplexReasoning.score_model("model-mini-x", None)
    );
    assert!(
        FastToolUse.score_model("model-mini-x", None)
            > FastToolUse.score_model("model-reason-x", None)
    );
    // Large-context scoring rewards bigger windows monotonically.
    let scores: Vec<i64> = [50_000, 100_000, 200_000, 1_000_000]
        .iter()
        .map(|ctx| LargeContext.score_model("model-x", Some(*ctx)))
        .collect();
    assert!(
        scores.windows(2).all(|pair| pair[0] < pair[1]),
        "{scores:?}"
    );
}

#[tokio::test]
async fn gate_limits_are_sane_and_unique_origin_admits() {
    let configured = super::gate::max_in_flight();
    assert!((1..=64).contains(&configured), "configured {configured}");
    let effective = super::gate::effective_max_in_flight();
    assert!(
        (1..=configured).contains(&effective),
        "effective {effective} within configured {configured}"
    );
    // A fresh origin admits immediately and repeatedly once permits drop.
    let origin = url::Url::parse("https://depth-tests.invalid")
        .unwrap()
        .origin();
    for _ in 0..3 {
        let permit = tokio::time::timeout(
            Duration::from_secs(5),
            super::gate::acquire_for_origin(&origin),
        )
        .await
        .expect("fresh origin admits without pacing")
        .unwrap();
        drop(permit);
    }
}
