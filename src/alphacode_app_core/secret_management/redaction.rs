//! Secret Redaction Engine
//!
//! Provides structured redaction with provenance tracking for different
//! output channels (model context, logs, telemetry, session exports, etc.).

use super::detection::{
    ASSIGNMENT_KEY_TYPES, ASSIGNMENT_REDACTION_REGEXES, DIRECT_PATTERN_REGEXES,
    DIRECT_PATTERN_SPECS, GENERIC_ASSIGNMENT_REGEXES, GENERIC_ASSIGNMENT_SPECS,
};
use crate::secret_management::SecretType;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// Scope of redaction - determines what gets redacted where
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RedactionScope {
    /// Full redaction - all secrets redacted everywhere.
    ///
    /// Default because a missing configuration must fail closed: resolving to
    /// a narrower scope would silently leak a secret that a stricter scope
    /// would have caught.
    #[default]
    Full,
    /// Model context only - redact from model-visible content
    ModelContext,
    /// Logs and telemetry only
    LogsAndTelemetry,
    /// Session exports and persistence
    SessionExport,
    /// Debug output and crash reports
    DebugOutput,
    /// Minimal - only high-confidence direct patterns
    Minimal,
}

/// Context for redaction decisions
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RedactionContext {
    /// Scope of redaction
    pub scope: RedactionScope,
    /// Session ID for provenance tracking
    pub session_id: Option<String>,
    /// Tool name if redacting tool output
    pub tool_name: Option<String>,
    /// Whether this is streaming output
    pub is_streaming: bool,
    /// Custom patterns to also redact
    pub custom_patterns: Vec<String>,
    /// Whether to preserve secret type markers
    pub preserve_type_markers: bool,
}

/// Result of redaction operation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RedactionResult {
    /// The redacted text
    pub redacted: String,
    /// Whether any redactions occurred
    pub has_redactions: bool,
    /// Number of secrets redacted
    pub count: usize,
    /// Types of secrets found
    pub secret_types: Vec<SecretType>,
    /// Provenance information for audit
    pub provenance: Vec<RedactionProvenance>,
}

/// Provenance tracking for redactions
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RedactionProvenance {
    pub secret_type: SecretType,
    pub pattern: String,
    pub location: usize,
    pub original_length: usize,
    pub replacement: String,
    pub confidence: f32,
}

/// Redaction engine with configurable rules
pub struct RedactionEngine {
    scope: RedactionScope,
    patterns: Vec<RedactionPattern>,
    assignment_patterns: Vec<RedactionPattern>,
}

#[derive(Debug, Clone)]
struct RedactionPattern {
    secret_type: SecretType,
    pattern: Regex,
    replacement: String,
    confidence: f32,
    scopes: Vec<RedactionScope>,
}

/// Compiled custom patterns, keyed by pattern text. `None` caches a
/// pattern that fails to compile so an invalid pattern is not retried
/// on every call either. Bounded: the map is cleared rather than
/// grown past the cap (patterns recur per session, so a clear only
/// costs one recompile each). Note the keys are the patterns
/// themselves — for escaped literal secrets that means an escaped
/// copy lives in process memory until eviction, the same residency
/// the caller's exact-value registry already gives the raw value;
/// nothing is persisted or logged.
static CUSTOM_PATTERN_CACHE: OnceLock<Mutex<HashMap<String, Option<Regex>>>> = OnceLock::new();

const MAX_CACHED_CUSTOM_PATTERNS: usize = 1024;

fn compiled_custom_pattern(pattern: &str) -> Option<Regex> {
    let cache = CUSTOM_PATTERN_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    // A poisoned lock still guards a usable map; recover it instead
    // of recompiling (or worse, skipping redaction) forever.
    {
        let cache = cache.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(compiled) = cache.get(pattern) {
            return compiled.clone();
        }
    }
    // Compile outside the lock; a racing thread may insert the same
    // pattern first, which the insert below harmlessly overwrites
    // with an equivalent regex.
    let compiled = Regex::new(pattern).ok();
    let mut cache = cache.lock().unwrap_or_else(|error| error.into_inner());
    if cache.len() >= MAX_CACHED_CUSTOM_PATTERNS {
        cache.clear();
    }
    cache.insert(pattern.to_string(), compiled.clone());
    compiled
}

impl RedactionEngine {
    pub fn new(scope: RedactionScope) -> Self {
        let mut engine = Self {
            scope,
            patterns: Vec::new(),
            assignment_patterns: Vec::new(),
        };
        engine.load_default_patterns();
        engine
    }

    pub fn with_scope(mut self, scope: RedactionScope) -> Self {
        self.scope = scope;
        self
    }

    fn load_default_patterns(&mut self) {
        // Direct secret patterns come from the shared table in
        // `detection` (DIRECT_PATTERN_SPECS / DIRECT_PATTERN_REGEXES) that
        // the classifier also uses, so detection and redaction can no
        // longer drift apart (W-16/W-17). The one deliberate unification:
        // the private-key pattern is the broader full-block pattern this
        // engine always had, now shared with detection.
        let all_scopes = vec![
            RedactionScope::Full,
            RedactionScope::ModelContext,
            RedactionScope::LogsAndTelemetry,
            RedactionScope::SessionExport,
            RedactionScope::DebugOutput,
        ];
        for (spec, regex) in DIRECT_PATTERN_SPECS
            .iter()
            .zip(DIRECT_PATTERN_REGEXES.iter())
        {
            let mut scopes = all_scopes.clone();
            // `Minimal` means what its documentation says — only
            // high-confidence direct patterns. Previously no pattern
            // carried Minimal in its scope list, so a Minimal context
            // silently redacted nothing at all.
            if spec.confidence >= 0.9 {
                scopes.push(RedactionScope::Minimal);
            }
            // The broad AWS-secret heuristic (any 40-char base64-ish run,
            // confidence 0.7) must not fire for logs/telemetry: log lines
            // legitimately carry 40-char git SHAs, request ids, and
            // content hashes, and redacting them would destroy the log's
            // diagnostic value. The specific patterns (AKIA ids, tokens,
            // private keys, assignments below) still protect logs; the
            // heuristic keeps firing for model context, exports, debug
            // output, and Full scope.
            if spec.secret_type == SecretType::AwsSecretKey {
                scopes.retain(|s| *s != RedactionScope::LogsAndTelemetry);
            }
            self.patterns.push(RedactionPattern {
                secret_type: spec.secret_type,
                pattern: regex.clone(),
                replacement: spec.replacement.to_string(),
                confidence: spec.confidence,
                scopes,
            });
        }

        // Assignment patterns (environment variables, config files), from
        // the same shared key list detection uses; the regexes are the
        // shared once-compiled ASSIGNMENT_REDACTION_REGEXES (W-17).
        // Group 1 is the `KEY = ` prefix, which the replacement keeps
        // while the value is redacted.
        for ((key, secret_type), pattern) in ASSIGNMENT_KEY_TYPES
            .iter()
            .zip(ASSIGNMENT_REDACTION_REGEXES.iter())
        {
            self.assignment_patterns.push(RedactionPattern {
                secret_type: *secret_type,
                pattern: pattern.clone(),
                replacement: format!("${{1}}[REDACTED_{}]", key),
                confidence: 0.8,
                scopes: all_scopes.clone(),
            });
        }

        // Generic shapes the per-key table cannot express: JSON pairs,
        // `export KEY=…`, colon/YAML/header forms, bearer and cookie
        // headers, under arbitrary secret-bearing key names. Same
        // group-1-prefix replacement contract as above.
        for (spec, pattern) in GENERIC_ASSIGNMENT_SPECS
            .iter()
            .zip(GENERIC_ASSIGNMENT_REGEXES.iter())
        {
            self.assignment_patterns.push(RedactionPattern {
                secret_type: spec.secret_type,
                pattern: pattern.clone(),
                replacement: spec.replacement.to_string(),
                confidence: 0.8,
                scopes: all_scopes.clone(),
            });
        }
    }

    /// Redact secrets from text
    pub fn redact(&self, text: &str, context: RedactionContext) -> RedactionResult {
        if text.is_empty() {
            return RedactionResult {
                redacted: text.to_string(),
                has_redactions: false,
                count: 0,
                secret_types: Vec::new(),
                provenance: Vec::new(),
            };
        }

        let effective_scope = context.scope;
        let mut redacted = text.to_string();
        let mut provenance = Vec::new();
        let mut secret_types = Vec::new();

        // Apply direct patterns
        for pattern in &self.patterns {
            if !pattern.scopes.contains(&effective_scope) {
                continue;
            }

            // Collect owned matches (with capture group 1, if the pattern has
            // one) before mutating `redacted`: the iterator borrows it.
            //
            // Group 1 matters for assignment rules, whose replacement is a
            // template like "${1}[REDACTED_OPENAI_API_KEY]". `replace_range`
            // inserts text literally and does not expand `$1`, so the template
            // has to be expanded here or the output contains a raw "${1}".
            let matches: Vec<(usize, usize, Option<String>)> = pattern
                .pattern
                .captures_iter(&redacted)
                .filter_map(|caps| {
                    // Group 0 is the whole match and always exists for a
                    // successful capture; filter_map just avoids asserting it.
                    let whole = caps.get(0)?;
                    Some((
                        whole.start(),
                        whole.end(),
                        caps.get(1).map(|m| m.as_str().to_string()),
                    ))
                })
                .collect();
            for (start, end, group1) in matches.into_iter().rev() {
                let replacement = if context.preserve_type_markers {
                    format!("[REDACTED:{:?}]", pattern.secret_type)
                } else {
                    match &group1 {
                        Some(text) => pattern.replacement.replace("${1}", text),
                        None => pattern.replacement.clone(),
                    }
                };

                provenance.push(RedactionProvenance {
                    secret_type: pattern.secret_type,
                    pattern: pattern.pattern.as_str().to_string(),
                    location: start,
                    original_length: end - start,
                    replacement: replacement.clone(),
                    confidence: pattern.confidence,
                });

                secret_types.push(pattern.secret_type);

                // Replace in string
                redacted.replace_range(start..end, &replacement);
            }
        }

        // Apply assignment patterns
        for pattern in &self.assignment_patterns {
            if !pattern.scopes.contains(&effective_scope) {
                continue;
            }

            // Collect owned (start, end) pairs: the iterator borrows `redacted`,
            // and the loop body mutates it, so the borrow must end here.
            let matches: Vec<(usize, usize, Option<String>)> = pattern
                .pattern
                .captures_iter(&redacted)
                .filter_map(|caps| {
                    // Group 0 is the whole match and always exists for a
                    // successful capture; filter_map just avoids asserting it.
                    let whole = caps.get(0)?;
                    Some((
                        whole.start(),
                        whole.end(),
                        caps.get(1).map(|m| m.as_str().to_string()),
                    ))
                })
                .collect();
            for (start, end, group1) in matches.into_iter().rev() {
                let replacement = if context.preserve_type_markers {
                    format!("[REDACTED:{:?}]", pattern.secret_type)
                } else {
                    // Assignment rules keep the key (capture group 1) and
                    // redact the value; the template carries the key name.
                    match &group1 {
                        Some(text) => pattern.replacement.replace("${1}", text),
                        None => pattern.replacement.clone(),
                    }
                };

                provenance.push(RedactionProvenance {
                    secret_type: pattern.secret_type,
                    pattern: pattern.pattern.as_str().to_string(),
                    location: start,
                    original_length: end - start,
                    replacement: replacement.clone(),
                    confidence: pattern.confidence,
                });

                secret_types.push(pattern.secret_type);
                redacted.replace_range(start..end, &replacement);
            }
        }

        // Apply custom patterns. These are true regexes at this API
        // (callers that hold literal secret values escape them first),
        // so semantics stay regex; only compilation is cached, since
        // the same patterns recur on every export flush.
        for custom_pattern in &context.custom_patterns {
            if let Some(re) = compiled_custom_pattern(custom_pattern) {
                let matches: Vec<(usize, usize)> = re
                    .find_iter(&redacted)
                    .map(|m| (m.start(), m.end()))
                    .collect();
                for &(start, end) in matches.iter().rev() {
                    let replacement = "[REDACTED_CUSTOM]".to_string();

                    provenance.push(RedactionProvenance {
                        secret_type: SecretType::Unknown,
                        pattern: custom_pattern.clone(),
                        location: start,
                        original_length: end - start,
                        replacement: replacement.clone(),
                        confidence: 0.5,
                    });

                    redacted.replace_range(start..end, &replacement);
                }
            }
        }

        // Deduplicate secret types
        secret_types.sort();
        secret_types.dedup();

        RedactionResult {
            redacted,
            has_redactions: !provenance.is_empty(),
            count: provenance.len(),
            secret_types,
            provenance,
        }
    }

    /// Quick check if text likely contains secrets
    pub fn likely_contains_secrets(&self, text: &str) -> bool {
        for pattern in &self.patterns {
            if pattern.pattern.is_match(text) {
                return true;
            }
        }
        for pattern in &self.assignment_patterns {
            if pattern.pattern.is_match(text) {
                return true;
            }
        }
        false
    }
}

impl Default for RedactionEngine {
    fn default() -> Self {
        Self::new(RedactionScope::Full)
    }
}

/// Global redaction engine for easy access
static GLOBAL_REDACTION_ENGINE: OnceLock<RedactionEngine> = OnceLock::new();

/// Get or create global redaction engine
pub fn global_redaction_engine() -> &'static RedactionEngine {
    GLOBAL_REDACTION_ENGINE.get_or_init(|| RedactionEngine::new(RedactionScope::Full))
}

/// Redact text using global engine with default context
pub fn redact_text(text: &str) -> RedactionResult {
    global_redaction_engine().redact(text, RedactionContext::default())
}

/// Redact text for model context
pub fn redact_for_model(text: &str, session_id: Option<&str>) -> RedactionResult {
    let context = RedactionContext {
        scope: RedactionScope::ModelContext,
        session_id: session_id.map(|s| s.to_string()),
        ..Default::default()
    };
    global_redaction_engine().redact(text, context)
}

/// Redact text for logs/telemetry
pub fn redact_for_logs(text: &str) -> RedactionResult {
    let context = RedactionContext {
        scope: RedactionScope::LogsAndTelemetry,
        ..Default::default()
    };
    global_redaction_engine().redact(text, context)
}

/// Redact text for session export
pub fn redact_for_export(text: &str, session_id: Option<&str>) -> RedactionResult {
    let context = RedactionContext {
        scope: RedactionScope::SessionExport,
        session_id: session_id.map(|s| s.to_string()),
        ..Default::default()
    };
    global_redaction_engine().redact(text, context)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_redact_anthropic_key() {
        let engine = RedactionEngine::new(RedactionScope::Full);
        let text = "My key is sk-ant-oat01-abcdefghijklmnopqrstuvwxyz";
        let result = engine.redact(text, RedactionContext::default());

        assert!(result.has_redactions);
        assert_eq!(result.count, 1);
        assert!(result.redacted.contains("[REDACTED_ANTHROPIC_KEY]"));
        assert!(!result.redacted.contains("sk-ant-oat01-"));
    }

    #[test]
    fn test_redact_multiple_secrets() {
        let engine = RedactionEngine::new(RedactionScope::Full);
        let text = "Key1: sk-ant-oat01-abcdefghijklmnopqrstuvwxyz Key2: ghp_abcdefghijklmnopqrstuvwxyz123456";
        let result = engine.redact(text, RedactionContext::default());

        assert!(result.has_redactions);
        assert_eq!(result.count, 2);
        assert!(result.redacted.contains("[REDACTED_ANTHROPIC_KEY]"));
        assert!(result.redacted.contains("[REDACTED_GITHUB_TOKEN]"));
    }

    #[test]
    fn test_redact_assignment_pattern() {
        let engine = RedactionEngine::new(RedactionScope::Full);
        let text = "export OPENAI_API_KEY=sk-abcdefghijklmnopqrstuvwxyz123456789012345678901234";
        let result = engine.redact(text, RedactionContext::default());

        assert!(result.has_redactions);
        // The value is redacted and the key name is preserved. The marker is
        // the specific one ([REDACTED_OPENAI_KEY]) because the direct OpenAI
        // pattern runs before the generic assignment rule and is more precise;
        // that precedence is intended, so this asserts it rather than a
        // generic marker.
        assert!(
            result
                .redacted
                .contains("OPENAI_API_KEY=[REDACTED_OPENAI_KEY]"),
            "got: {}",
            result.redacted
        );
    }

    #[test]
    fn test_redact_private_key() {
        let engine = RedactionEngine::new(RedactionScope::Full);
        let text =
            "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA...\n-----END RSA PRIVATE KEY-----";
        let result = engine.redact(text, RedactionContext::default());

        assert!(result.has_redactions);
        assert!(result.redacted.contains("[REDACTED_PRIVATE_KEY]"));
    }

    #[test]
    fn test_redact_jwt() {
        let engine = RedactionEngine::new(RedactionScope::Full);
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiaWF0IjoxNTE2MjM5MDIyfQ.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
        let text = format!("Token: {}", jwt);
        let result = engine.redact(&text, RedactionContext::default());

        assert!(result.has_redactions);
        assert!(result.redacted.contains("[REDACTED_JWT]"));
    }

    #[test]
    fn test_scope_filtering() {
        let engine = RedactionEngine::new(RedactionScope::ModelContext);
        let text = "Key: sk-ant-oat01-abcdefghijklmnopqrstuvwxyz";

        // Should redact for model context
        let result = engine.redact(
            text,
            RedactionContext {
                scope: RedactionScope::ModelContext,
                ..Default::default()
            },
        );
        assert!(result.has_redactions);

        // But if we use a scope that doesn't include model context...
        // (All default patterns include ModelContext, so this would still redact)
    }

    #[test]
    fn test_logs_scope_spares_long_hex_identifiers() {
        // The 40-char AWS-secret heuristic must not fire for logs: a git
        // SHA is 40 hex chars and appears in log lines constantly, and
        // redacting it would destroy the log's diagnostic value.
        let sha = "c30ed6b86537538b56d9f518162c810bf187837d";
        let text = format!("checked out {sha} for workspace");
        let result = redact_for_logs(&text);
        assert!(
            !result.has_redactions,
            "log line mangled: {}",
            result.redacted
        );
        assert_eq!(result.redacted, text);

        // The same bare 40-char value in a Full context is still treated
        // as a possible AWS secret key — the exclusion is log-scoped only.
        let engine = RedactionEngine::new(RedactionScope::Full);
        let result = engine.redact(&text, RedactionContext::default());
        assert!(result.has_redactions);
    }

    #[test]
    fn test_logs_scope_still_redacts_specific_secrets() {
        // Specific, unambiguous patterns keep protecting logs.
        let result = redact_for_logs("provider echoed key AKIAIOSFODNN7EXAMPLE in error");
        assert!(result.has_redactions);
        assert!(!result.redacted.contains("AKIAIOSFODNN7EXAMPLE"));
        assert!(result.redacted.contains("[REDACTED_AWS_ACCESS_KEY]"));

        // Assignment rules keep the key name and redact the value.
        let result = redact_for_logs("DEEPSEEK_API_KEY=fixture-value-123");
        assert!(result.has_redactions);
        assert!(!result.redacted.contains("fixture-value-123"));
        assert!(result.redacted.contains("DEEPSEEK_API_KEY="));
    }

    #[test]
    fn test_minimal_scope_redacts_only_high_confidence_direct_patterns() {
        // Minimal is documented as "only high-confidence direct
        // patterns"; before the Ascension fix no pattern carried the
        // Minimal scope, so it silently redacted nothing.
        let engine = RedactionEngine::new(RedactionScope::Minimal);
        let ctx = RedactionContext {
            scope: RedactionScope::Minimal,
            ..Default::default()
        };
        // High-confidence direct pattern: redacted under Minimal.
        let result = engine.redact("key AKIAIOSFODNN7EXAMPLE", ctx.clone());
        assert!(result.has_redactions);
        // Assignment rules are not direct patterns: untouched.
        let result = engine.redact("DEEPSEEK_API_KEY=fixture-value-123", ctx.clone());
        assert!(!result.has_redactions, "got: {}", result.redacted);
        // The 0.7-confidence heuristic is not high-confidence: untouched.
        let result = engine.redact("c30ed6b86537538b56d9f518162c810bf187837d", ctx);
        assert!(!result.has_redactions);
    }

    #[test]
    fn test_provenance_tracking() {
        let engine = RedactionEngine::new(RedactionScope::Full);
        let text = "Key: sk-ant-oat01-abcdefghijklmnopqrstuvwxyz";
        let result = engine.redact(text, RedactionContext::default());

        assert_eq!(result.provenance.len(), 1);
        assert_eq!(
            result.provenance[0].secret_type,
            SecretType::AnthropicApiKey
        );
        assert!(result.provenance[0].confidence > 0.9);
    }

    #[test]
    fn detection_and_redaction_share_the_same_pattern_set() {
        // W-16/W-17 drift regression: both modules build from
        // DIRECT_PATTERN_SPECS, and this pins that they stay in lockstep —
        // the engine's compiled patterns are exactly the shared table, in
        // order, and samples are matched by both paths.
        use crate::secret_management::SecretClassifier;

        let engine = RedactionEngine::new(RedactionScope::Full);
        let engine_patterns: Vec<&str> =
            engine.patterns.iter().map(|p| p.pattern.as_str()).collect();
        let shared_patterns: Vec<&str> = DIRECT_PATTERN_SPECS
            .iter()
            .map(|s| (s.matcher)().as_str())
            .collect();
        assert_eq!(engine_patterns, shared_patterns);

        let classifier = SecretClassifier::new();

        // Sample private key (full block — the broader shared pattern).
        let key =
            "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA...\n-----END RSA PRIVATE KEY-----";
        assert_eq!(classifier.classify(key), SecretType::PrivateKey);
        let result = engine.redact(key, RedactionContext::default());
        assert!(result.redacted.contains("[REDACTED_PRIVATE_KEY]"));
        assert!(!result.redacted.contains("MIIEowIBAAKCAQEA"));

        // Sample API token.
        let token = "ghp_abcdefghijklmnopqrstuvwxyz123456";
        assert_eq!(classifier.classify(token), SecretType::GitHubToken);
        let result = engine.redact(token, RedactionContext::default());
        assert!(result.redacted.contains("[REDACTED_GITHUB_TOKEN]"));
        assert!(!result.redacted.contains("ghp_"));
    }

    #[test]
    fn test_empty_text() {
        let engine = RedactionEngine::new(RedactionScope::Full);
        let result = engine.redact("", RedactionContext::default());

        assert!(!result.has_redactions);
        assert_eq!(result.count, 0);
    }

    #[test]
    fn custom_patterns_are_cached_with_identical_semantics() {
        let engine = RedactionEngine::new(RedactionScope::Full);
        // A true regex custom pattern, unique to this test so the
        // shared cache entry is attributable to it.
        let pattern = r"tok-[0-9]{4}-cachetest".to_string();
        let context = RedactionContext {
            custom_patterns: vec![pattern.clone()],
            ..Default::default()
        };
        let text = "a tok-1234-cachetest b tok-99-cachetest c";
        let first = engine.redact(text, context.clone());
        assert_eq!(first.redacted, "a [REDACTED_CUSTOM] b tok-99-cachetest c");
        assert_eq!(first.count, 1);
        assert_eq!(first.provenance[0].pattern, pattern.as_str());
        // Second call goes through the cache and must agree exactly.
        let second = engine.redact(text, context);
        assert_eq!(second.redacted, first.redacted);
        assert_eq!(second.count, first.count);
        let cache = CUSTOM_PATTERN_CACHE
            .get()
            .expect("cache initialized by redact")
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        assert!(
            matches!(cache.get(&pattern), Some(Some(_))),
            "compiled pattern cached"
        );
        drop(cache);

        // An escaped literal (how exact secret values arrive) matches
        // literally, metacharacters included, on both calls.
        let literal = regex::escape("p@ss.w0rd+cachetest");
        let context = RedactionContext {
            custom_patterns: vec![literal],
            ..Default::default()
        };
        for _ in 0..2 {
            let result = engine.redact(
                "x p@ss.w0rd+cachetest y p@ssXw0rd+cachetest",
                context.clone(),
            );
            assert_eq!(result.redacted, "x [REDACTED_CUSTOM] y p@ssXw0rd+cachetest");
            assert_eq!(result.count, 1);
        }

        // An invalid pattern is ignored (and its failure cached), not
        // an error and not a redaction.
        let context = RedactionContext {
            custom_patterns: vec!["([invalid-cachetest".to_string()],
            ..Default::default()
        };
        for _ in 0..2 {
            let result = engine.redact("plain text", context.clone());
            assert!(!result.has_redactions);
            assert_eq!(result.redacted, "plain text");
        }
    }

    #[test]
    fn test_no_secrets() {
        let engine = RedactionEngine::new(RedactionScope::Full);
        let text = "This is just normal text with no secrets at all.";
        let result = engine.redact(text, RedactionContext::default());

        assert!(!result.has_redactions);
        assert_eq!(result.redacted, text);
    }

    #[test]
    fn generic_assignment_shapes_are_redacted() {
        let engine = RedactionEngine::new(RedactionScope::Full);
        let cases = [
            (
                r#"{"api_key": "abc123secret", "name": "demo"}"#,
                "abc123secret",
            ),
            ("{'client_secret': 'shhh-value-9'}", "shhh-value-9"),
            ("export MY_CUSTOM_TOKEN=tok-value-123", "tok-value-123"),
            ("MY_PASSWORD=hunter2", "hunter2"),
            ("run with access_token=abc123def456 now", "abc123def456"),
            ("api_key: abc123def456", "abc123def456"),
            ("x-api-key: abc123def456", "abc123def456"),
            ("Authorization: Bearer abc123def456", "abc123def456"),
            ("Authorization: Basic dXNlcjpwYXNz123", "dXNlcjpwYXNz123"),
            (
                "curl -H \"Cookie: session=abc123; theme=dark\" https://example.test",
                "abc123",
            ),
            ("Set-Cookie: sid=abc123; HttpOnly", "abc123"),
            (
                "-----BEGIN PRIVATE KEY-----\nMIIEvgIBADANBg==\n-----END PRIVATE KEY-----",
                "MIIEvgIBADANBg",
            ),
            (
                "-----BEGIN ENCRYPTED PRIVATE KEY-----\nMIIEvgIBADANBg==",
                "-----BEGIN ENCRYPTED PRIVATE KEY-----",
            ),
        ];
        for (text, secret) in cases {
            let result = engine.redact(text, RedactionContext::default());
            assert!(result.has_redactions, "no redaction for {text:?}");
            assert!(
                !result.redacted.contains(secret),
                "secret survived in {text:?} -> {:?}",
                result.redacted
            );
        }
        // JSON structure survives: key and closing quote kept.
        let result = engine.redact(
            r#"{"api_key": "abc123secret", "name": "demo"}"#,
            RedactionContext::default(),
        );
        assert!(
            result
                .redacted
                .contains(r#""api_key": "[REDACTED_GENERIC_SECRET]""#),
            "got {:?}",
            result.redacted
        );
        assert!(result.redacted.contains(r#""name": "demo""#));
    }

    #[test]
    fn generic_patterns_leave_benign_text_alone() {
        let engine = RedactionEngine::new(RedactionScope::Full);
        for text in [
            "the token count = 42 items in total",
            "token_count=12345678",
            "author = Jane Doe",
            "Password: required for login",
            "Bearer authentication is supported",
            "Cookie: chocolate chip, serves 12",
            "the secretary = busy today",
            "monkey = banana123456",
            r#"{"token_count": 12345678, "author": "Jane"}"#,
            "auth = enabled for all users",
        ] {
            let result = engine.redact(text, RedactionContext::default());
            assert_eq!(result.redacted, text, "benign text was redacted");
        }
    }
}
