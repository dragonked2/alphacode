//! Secret Detection and Classification
//!
//! Provides comprehensive secret pattern matching and classification.

use super::SecretDetection;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{LazyLock, OnceLock};

/// Types of secrets we can detect and classify
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SecretType {
    /// OpenAI API keys
    OpenAIApiKey,
    /// Anthropic API keys
    AnthropicApiKey,
    /// GitHub Personal Access Tokens
    GitHubToken,
    /// GitHub App tokens
    GitHubAppToken,
    /// Google API keys
    GoogleApiKey,
    /// Google OAuth tokens
    GoogleOAuthToken,
    /// Slack tokens
    SlackToken,
    /// AWS Access Keys
    AwsAccessKey,
    /// AWS Secret Keys
    AwsSecretKey,
    /// Generic API keys (high entropy strings)
    GenericApiKey,
    /// Database connection strings
    DatabaseUrl,
    /// Private keys (SSH, PGP, etc.)
    PrivateKey,
    /// JWT tokens
    JwtToken,
    /// OAuth credentials
    OAuthCredentials,
    /// Session cookies
    SessionCookie,
    /// CI/CD secrets
    CiCdSecret,
    /// Configuration values
    ConfigValue,
    /// Browser form credentials
    BrowserCredential,
    /// Temporary auth material
    TemporaryAuth,
    /// Unknown/other
    Unknown,
}

/// One row of the shared direct-pattern table (W-16/W-17).
///
/// This table is the *single* definition of the direct secret patterns.
/// Detection builds its classifier from it and the redaction engine builds
/// its replacement rules from it, so the two can no longer drift apart —
/// they previously carried verbatim copies that already had: detection
/// matched only a private key's `BEGIN` header while redaction matched the
/// whole key block. Where the copies diverged, the broader pattern won:
/// the private-key row below is redaction's full-block pattern, now used
/// by both.
pub(crate) struct DirectPatternSpec {
    pub secret_type: SecretType,
    /// Compile-time checked regex, shared by detection and redaction.
    pub matcher: fn() -> &'static Regex,
    pub confidence: f32,
    pub description: &'static str,
    /// Marker the redaction engine substitutes for a match.
    pub replacement: &'static str,
}

/// The shared direct secret patterns, in application order. Redaction
/// applies them in this order, so the broad heuristic (AWS secret key,
/// any 40-char base64-ish run) comes last, after the specific patterns
/// whose matches it could otherwise partially consume (JWT, private key).
pub(crate) const DIRECT_PATTERN_SPECS: &[DirectPatternSpec] = &[
    DirectPatternSpec {
        secret_type: SecretType::AnthropicApiKey,
        matcher: || lazy_regex::regex!(r"sk-ant-(?:oat|ort)01-[A-Za-z0-9_-]{20,}"),
        confidence: 0.99,
        description: "Anthropic API key",
        replacement: "[REDACTED_ANTHROPIC_KEY]",
    },
    DirectPatternSpec {
        secret_type: SecretType::OpenAIApiKey,
        matcher: || lazy_regex::regex!(r"sk-[A-Za-z0-9]{48,}"),
        confidence: 0.95,
        description: "OpenAI API key",
        replacement: "[REDACTED_OPENAI_KEY]",
    },
    DirectPatternSpec {
        secret_type: SecretType::OpenAIApiKey,
        matcher: || lazy_regex::regex!(r"sk-proj-[A-Za-z0-9_-]{40,}"),
        confidence: 0.99,
        description: "OpenAI project API key",
        replacement: "[REDACTED_OPENAI_PROJ_KEY]",
    },
    DirectPatternSpec {
        secret_type: SecretType::GitHubToken,
        matcher: || lazy_regex::regex!(r"ghp_[A-Za-z0-9]{20,}"),
        confidence: 0.99,
        description: "GitHub Personal Access Token",
        replacement: "[REDACTED_GITHUB_TOKEN]",
    },
    DirectPatternSpec {
        secret_type: SecretType::GitHubAppToken,
        matcher: || lazy_regex::regex!(r"github_pat_[A-Za-z0-9_]{20,}"),
        confidence: 0.99,
        description: "GitHub App token",
        replacement: "[REDACTED_GITHUB_APP_TOKEN]",
    },
    DirectPatternSpec {
        secret_type: SecretType::GoogleApiKey,
        matcher: || lazy_regex::regex!(r"AIza[0-9A-Za-z_-]{20,}"),
        confidence: 0.99,
        description: "Google API key",
        replacement: "[REDACTED_GOOGLE_API_KEY]",
    },
    DirectPatternSpec {
        secret_type: SecretType::GoogleOAuthToken,
        matcher: || lazy_regex::regex!(r"ya29\.[A-Za-z0-9._-]{20,}"),
        confidence: 0.95,
        description: "Google OAuth token",
        replacement: "[REDACTED_GOOGLE_OAUTH]",
    },
    DirectPatternSpec {
        secret_type: SecretType::SlackToken,
        matcher: || lazy_regex::regex!(r"xox[baprs]-[A-Za-z0-9-]{10,}"),
        confidence: 0.95,
        description: "Slack token",
        replacement: "[REDACTED_SLACK_TOKEN]",
    },
    DirectPatternSpec {
        secret_type: SecretType::AwsAccessKey,
        matcher: || lazy_regex::regex!(r"AKIA[0-9A-Z]{16}"),
        confidence: 0.99,
        description: "AWS Access Key ID",
        replacement: "[REDACTED_AWS_ACCESS_KEY]",
    },
    DirectPatternSpec {
        secret_type: SecretType::PrivateKey,
        // The broader of the two previously-diverged copies: the whole
        // key block, not just the BEGIN header (W-16/W-17).
        matcher: || {
            lazy_regex::regex!(
                r"-----BEGIN (?:RSA|DSA|EC|OPENSSH) PRIVATE KEY-----[\s\S]*?-----END (?:RSA|DSA|EC|OPENSSH) PRIVATE KEY-----"
            )
        },
        confidence: 0.99,
        description: "Private key",
        replacement: "[REDACTED_PRIVATE_KEY]",
    },
    DirectPatternSpec {
        secret_type: SecretType::JwtToken,
        matcher: || lazy_regex::regex!(r"eyJ[A-Za-z0-9_-]*\.eyJ[A-Za-z0-9_-]*\.[A-Za-z0-9_-]*"),
        confidence: 0.9,
        description: "JWT token",
        replacement: "[REDACTED_JWT]",
    },
    DirectPatternSpec {
        secret_type: SecretType::PrivateKey,
        // Generic block/header: any `BEGIN … PRIVATE KEY` label
        // (unlabelled PKCS#8, ENCRYPTED, vendor labels), whole block
        // when the END line is present, header line alone when the
        // block was truncated. The specific RSA/DSA/EC/OPENSSH pattern
        // above runs first; this catches the rest.
        matcher: || {
            lazy_regex::regex!(
                r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----[\s\S]*?-----END (?:[A-Z0-9]+ )*PRIVATE KEY-----|-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----"
            )
        },
        confidence: 0.99,
        description: "Private key (generic)",
        replacement: "[REDACTED_PRIVATE_KEY]",
    },
    DirectPatternSpec {
        secret_type: SecretType::AwsSecretKey,
        matcher: || lazy_regex::regex!(r"[A-Za-z0-9/+=]{40}"),
        confidence: 0.7,
        description: "AWS Secret Access Key (heuristic)",
        replacement: "[REDACTED_AWS_SECRET_KEY]",
    },
];

/// The shared patterns, compiled once. This replaces the per-construction
/// `Regex::new(...).unwrap()` calls both modules used to make every time a
/// classifier or redaction engine was built.
pub(crate) static DIRECT_PATTERN_REGEXES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    DIRECT_PATTERN_SPECS
        .iter()
        .map(|spec| (spec.matcher)().clone())
        .collect()
});

/// Assignment matching and redaction share one ordered declaration. Every
/// regular expression is checked during compilation rather than on first use.
macro_rules! assignment_patterns {
    ($(($key:literal, $kind:ident, $detection:literal, $redaction:literal)),* $(,)?) => {
        pub(crate) const ASSIGNMENT_KEY_TYPES: &[(&str, SecretType)] = &[$(($key, SecretType::$kind)),*];
        pub(crate) static ASSIGNMENT_DETECTION_REGEXES: LazyLock<Vec<Regex>> = LazyLock::new(|| vec![$((*lazy_regex::regex!($detection)).clone()),*]);
        pub(crate) static ASSIGNMENT_REDACTION_REGEXES: LazyLock<Vec<Regex>> = LazyLock::new(|| vec![$((*lazy_regex::regex!($redaction)).clone()),*]);
    };
}

assignment_patterns! {
    ("OPENROUTER_API_KEY", GenericApiKey, r"(?m)^\s*OPENROUTER_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*OPENROUTER_API_KEY\s*=\s*)[^\r\n]+"),
    ("OPENCODE_API_KEY", GenericApiKey, r"(?m)^\s*OPENCODE_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*OPENCODE_API_KEY\s*=\s*)[^\r\n]+"),
    ("OPENCODE_GO_API_KEY", GenericApiKey, r"(?m)^\s*OPENCODE_GO_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*OPENCODE_GO_API_KEY\s*=\s*)[^\r\n]+"),
    ("ZHIPU_API_KEY", GenericApiKey, r"(?m)^\s*ZHIPU_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*ZHIPU_API_KEY\s*=\s*)[^\r\n]+"),
    ("ZAI_API_KEY", GenericApiKey, r"(?m)^\s*ZAI_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*ZAI_API_KEY\s*=\s*)[^\r\n]+"),
    ("AI302_API_KEY", GenericApiKey, r"(?m)^\s*AI302_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*AI302_API_KEY\s*=\s*)[^\r\n]+"),
    ("BASETEN_API_KEY", GenericApiKey, r"(?m)^\s*BASETEN_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*BASETEN_API_KEY\s*=\s*)[^\r\n]+"),
    ("CORTECS_API_KEY", GenericApiKey, r"(?m)^\s*CORTECS_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*CORTECS_API_KEY\s*=\s*)[^\r\n]+"),
    ("DEEPSEEK_API_KEY", GenericApiKey, r"(?m)^\s*DEEPSEEK_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*DEEPSEEK_API_KEY\s*=\s*)[^\r\n]+"),
    ("FIRMWARE_API_KEY", GenericApiKey, r"(?m)^\s*FIRMWARE_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*FIRMWARE_API_KEY\s*=\s*)[^\r\n]+"),
    ("HF_TOKEN", GenericApiKey, r"(?m)^\s*HF_TOKEN\s*=\s*[^\r\n]+", r"(?m)^(\s*HF_TOKEN\s*=\s*)[^\r\n]+"),
    ("MOONSHOT_API_KEY", GenericApiKey, r"(?m)^\s*MOONSHOT_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*MOONSHOT_API_KEY\s*=\s*)[^\r\n]+"),
    ("NEBIUS_API_KEY", GenericApiKey, r"(?m)^\s*NEBIUS_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*NEBIUS_API_KEY\s*=\s*)[^\r\n]+"),
    ("SCALEWAY_API_KEY", GenericApiKey, r"(?m)^\s*SCALEWAY_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*SCALEWAY_API_KEY\s*=\s*)[^\r\n]+"),
    ("STACKIT_API_KEY", GenericApiKey, r"(?m)^\s*STACKIT_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*STACKIT_API_KEY\s*=\s*)[^\r\n]+"),
    ("GROQ_API_KEY", GenericApiKey, r"(?m)^\s*GROQ_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*GROQ_API_KEY\s*=\s*)[^\r\n]+"),
    ("MISTRAL_API_KEY", GenericApiKey, r"(?m)^\s*MISTRAL_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*MISTRAL_API_KEY\s*=\s*)[^\r\n]+"),
    ("PERPLEXITY_API_KEY", GenericApiKey, r"(?m)^\s*PERPLEXITY_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*PERPLEXITY_API_KEY\s*=\s*)[^\r\n]+"),
    ("TOGETHER_API_KEY", GenericApiKey, r"(?m)^\s*TOGETHER_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*TOGETHER_API_KEY\s*=\s*)[^\r\n]+"),
    ("DEEPINFRA_API_KEY", GenericApiKey, r"(?m)^\s*DEEPINFRA_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*DEEPINFRA_API_KEY\s*=\s*)[^\r\n]+"),
    ("XAI_API_KEY", GenericApiKey, r"(?m)^\s*XAI_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*XAI_API_KEY\s*=\s*)[^\r\n]+"),
    ("LMSTUDIO_API_KEY", GenericApiKey, r"(?m)^\s*LMSTUDIO_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*LMSTUDIO_API_KEY\s*=\s*)[^\r\n]+"),
    ("OLLAMA_API_KEY", GenericApiKey, r"(?m)^\s*OLLAMA_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*OLLAMA_API_KEY\s*=\s*)[^\r\n]+"),
    ("CHUTES_API_KEY", GenericApiKey, r"(?m)^\s*CHUTES_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*CHUTES_API_KEY\s*=\s*)[^\r\n]+"),
    ("CEREBRAS_API_KEY", GenericApiKey, r"(?m)^\s*CEREBRAS_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*CEREBRAS_API_KEY\s*=\s*)[^\r\n]+"),
    ("OPENAI_COMPAT_API_KEY", OpenAIApiKey, r"(?m)^\s*OPENAI_COMPAT_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*OPENAI_COMPAT_API_KEY\s*=\s*)[^\r\n]+"),
    ("ANTHROPIC_API_KEY", AnthropicApiKey, r"(?m)^\s*ANTHROPIC_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*ANTHROPIC_API_KEY\s*=\s*)[^\r\n]+"),
    ("OPENAI_API_KEY", OpenAIApiKey, r"(?m)^\s*OPENAI_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*OPENAI_API_KEY\s*=\s*)[^\r\n]+"),
    ("AZURE_OPENAI_API_KEY", OpenAIApiKey, r"(?m)^\s*AZURE_OPENAI_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*AZURE_OPENAI_API_KEY\s*=\s*)[^\r\n]+"),
    ("CURSOR_API_KEY", GenericApiKey, r"(?m)^\s*CURSOR_API_KEY\s*=\s*[^\r\n]+", r"(?m)^(\s*CURSOR_API_KEY\s*=\s*)[^\r\n]+"),
    ("GITHUB_TOKEN", GitHubToken, r"(?m)^\s*GITHUB_TOKEN\s*=\s*[^\r\n]+", r"(?m)^(\s*GITHUB_TOKEN\s*=\s*)[^\r\n]+"),
    ("DATABASE_URL", DatabaseUrl, r"(?m)^\s*DATABASE_URL\s*=\s*[^\r\n]+", r"(?m)^(\s*DATABASE_URL\s*=\s*)[^\r\n]+"),
    ("POSTGRES_URL", DatabaseUrl, r"(?m)^\s*POSTGRES_URL\s*=\s*[^\r\n]+", r"(?m)^(\s*POSTGRES_URL\s*=\s*)[^\r\n]+"),
    ("MYSQL_URL", DatabaseUrl, r"(?m)^\s*MYSQL_URL\s*=\s*[^\r\n]+", r"(?m)^(\s*MYSQL_URL\s*=\s*)[^\r\n]+"),
    ("MONGODB_URI", DatabaseUrl, r"(?m)^\s*MONGODB_URI\s*=\s*[^\r\n]+", r"(?m)^(\s*MONGODB_URI\s*=\s*)[^\r\n]+"),
    ("REDIS_URL", DatabaseUrl, r"(?m)^\s*REDIS_URL\s*=\s*[^\r\n]+", r"(?m)^(\s*REDIS_URL\s*=\s*)[^\r\n]+"),
    ("JWT_SECRET", ConfigValue, r"(?m)^\s*JWT_SECRET\s*=\s*[^\r\n]+", r"(?m)^(\s*JWT_SECRET\s*=\s*)[^\r\n]+"),
    ("SESSION_SECRET", SessionCookie, r"(?m)^\s*SESSION_SECRET\s*=\s*[^\r\n]+", r"(?m)^(\s*SESSION_SECRET\s*=\s*)[^\r\n]+"),
    ("COOKIE_SECRET", SessionCookie, r"(?m)^\s*COOKIE_SECRET\s*=\s*[^\r\n]+", r"(?m)^(\s*COOKIE_SECRET\s*=\s*)[^\r\n]+"),
}

/// Generic secret-assignment patterns, shared by detection and redaction.
///
/// The per-key table above only matches known key names at line start
/// (`KEY=value`). Secrets also leak as JSON (`"api_key": "…"`), shell
/// exports (`export CUSTOM_TOKEN=…`), YAML/header colon forms
/// (`x-api-key: …`), and bearer/cookie headers, under arbitrary key
/// names. These patterns match any key *ending* in a secret component
/// (`api_key`, `access_token`, `client_secret`, `password`, …) in those
/// shapes. Ending-anchored components keep benign neighbours out:
/// `token_count=…`, `author = …`, `secretary = …`, and `monkey = …`
/// do not match. Inline/colon values must look like a credential
/// (contain a digit, or be at least 12 chars) so prose like
/// `Password: required` and `Bearer authentication` survives; JSON and
/// line-start assignment values are structured enough to redact at any
/// length. Capture group 1 is the prefix redaction keeps.
pub(crate) struct GenericAssignmentSpec {
    pub secret_type: SecretType,
    pub matcher: fn() -> &'static Regex,
    /// Replacement template; `${1}` is the kept prefix.
    pub replacement: &'static str,
}

pub(crate) const GENERIC_ASSIGNMENT_SPECS: &[GenericAssignmentSpec] = &[
    GenericAssignmentSpec {
        secret_type: SecretType::GenericApiKey,
        matcher: || {
            lazy_regex::regex!(
                r#"(?i)("[A-Za-z0-9_.\-]*(?:api[_.\-]?key|access[_.\-]?key|private[_.\-]?key|secret|token|password|passwd|credentials?)"\s*:\s*")[^"\[\r\n][^"\r\n]{3,}"#
            )
        },
        replacement: "${1}[REDACTED_GENERIC_SECRET]",
    },
    GenericAssignmentSpec {
        secret_type: SecretType::GenericApiKey,
        matcher: || {
            lazy_regex::regex!(
                r#"(?i)('[A-Za-z0-9_.\-]*(?:api[_.\-]?key|access[_.\-]?key|private[_.\-]?key|secret|token|password|passwd|credentials?)'\s*:\s*')[^'\[\r\n][^'\r\n]{3,}"#
            )
        },
        replacement: "${1}[REDACTED_GENERIC_SECRET]",
    },
    GenericAssignmentSpec {
        secret_type: SecretType::GenericApiKey,
        matcher: || {
            lazy_regex::regex!(
                r#"(?im)^(\s*(?:export\s+)?[A-Za-z0-9_.\-]*(?:api[_.\-]?key|access[_.\-]?key|private[_.\-]?key|secret|token|password|passwd|credentials?)\s*=\s*)[^\[\r\n][^\r\n]*"#
            )
        },
        replacement: "${1}[REDACTED_GENERIC_SECRET]",
    },
    GenericAssignmentSpec {
        secret_type: SecretType::GenericApiKey,
        matcher: || {
            lazy_regex::regex!(
                r#"(?i)([\s{,;][A-Za-z0-9_.\-]*(?:api[_.\-]?key|access[_.\-]?key|private[_.\-]?key|secret|token|password|passwd|credentials?)\s*=\s*[\"']?)(?:[^\s\"',;}\]\[]*[0-9][^\s\"',;}\]\[]*|[^\s\"',;}\]\[]{12,})"#
            )
        },
        replacement: "${1}[REDACTED_GENERIC_SECRET]",
    },
    GenericAssignmentSpec {
        secret_type: SecretType::GenericApiKey,
        matcher: || {
            lazy_regex::regex!(
                r#"(?im)^(\s*[\"']?[A-Za-z0-9_.\-]*(?:api[_.\-]?key|access[_.\-]?key|private[_.\-]?key|secret|token|password|passwd|credentials?)[\"']?\s*:\s*[\"']?)(?:[^\s\"',;}\]\[]*[0-9][^\s\"',;}\]\[]*|[^\s\"',;}\]\[]{12,})"#
            )
        },
        replacement: "${1}[REDACTED_GENERIC_SECRET]",
    },
    GenericAssignmentSpec {
        secret_type: SecretType::GenericApiKey,
        matcher: || {
            lazy_regex::regex!(
                r#"(?i)([\s{,;][\"']?[A-Za-z0-9_.\-]*(?:api[_.\-]?key|access[_.\-]?key|private[_.\-]?key|secret|token|password|passwd|credentials?)[\"']?\s*:\s*[\"']?)(?:[^\s\"',;}\]\[]*[0-9][^\s\"',;}\]\[]*|[^\s\"',;}\]\[]{12,})"#
            )
        },
        replacement: "${1}[REDACTED_GENERIC_SECRET]",
    },
    GenericAssignmentSpec {
        secret_type: SecretType::TemporaryAuth,
        matcher: || {
            lazy_regex::regex!(
                r#"(?i)(authorization\s*:\s*(?:bearer|basic|token)\s+)[^\s\"'\[\r\n][^\s\"'\r\n]*"#
            )
        },
        replacement: "${1}[REDACTED_AUTH_HEADER]",
    },
    GenericAssignmentSpec {
        secret_type: SecretType::TemporaryAuth,
        matcher: || {
            lazy_regex::regex!(
                r#"(?i)(\bbearer\s+)(?:[A-Za-z0-9._~+/=\-]*[0-9][A-Za-z0-9._~+/=\-]*|[A-Za-z0-9._~+/=\-]{20,})"#
            )
        },
        replacement: "${1}[REDACTED_BEARER_TOKEN]",
    },
    GenericAssignmentSpec {
        secret_type: SecretType::SessionCookie,
        matcher: || {
            lazy_regex::regex!(
                r#"(?im)((?:^|[\s\"'])\s*(?:set-)?cookie\s*:\s*)[^\r\n\"']*=[^\r\n\"']*"#
            )
        },
        replacement: "${1}[REDACTED_COOKIE]",
    },
];

/// The generic assignment patterns, compiled once (see
/// [`GENERIC_ASSIGNMENT_SPECS`]).
pub(crate) static GENERIC_ASSIGNMENT_REGEXES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    GENERIC_ASSIGNMENT_SPECS
        .iter()
        .map(|spec| (spec.matcher)().clone())
        .collect()
});

/// A secret pattern with metadata
#[derive(Debug, Clone)]
pub struct SecretPattern {
    pub secret_type: SecretType,
    /// Compiled matcher. Not serialized: patterns are constructed in code and a
    /// `Regex` has no stable wire form. Serializing the source string instead
    /// would let a stale pattern outlive the code that defines it.
    pub pattern: Regex,
    pub confidence: f32,
    pub description: String,
}

/// Secret classifier using pattern matching
pub struct SecretClassifier {
    patterns: Vec<SecretPattern>,
    keyword_patterns: HashMap<SecretType, Vec<Regex>>,
}

impl Default for SecretClassifier {
    fn default() -> Self {
        Self::new()
    }
}

impl SecretClassifier {
    pub fn new() -> Self {
        // Build both sets directly. The previous version assigned
        // `keyword_patterns = Self::keyword_patterns()` after initialising it to
        // an empty map, so the first binding was dead (clippy: unused
        // assignment) and the intent was obscured.
        Self {
            // Direct patterns (high confidence)
            patterns: Self::direct_patterns(),
            // Keyword-based patterns (medium confidence, context-dependent)
            keyword_patterns: Self::keyword_patterns(),
        }
    }

    fn direct_patterns() -> Vec<SecretPattern> {
        // Built from the shared table (DIRECT_PATTERN_SPECS) that the
        // redaction engine also consumes — see the table's documentation.
        DIRECT_PATTERN_SPECS
            .iter()
            .zip(DIRECT_PATTERN_REGEXES.iter())
            .map(|(spec, regex)| SecretPattern {
                secret_type: spec.secret_type,
                pattern: regex.clone(),
                confidence: spec.confidence,
                description: spec.description.to_string(),
            })
            .collect()
    }

    fn keyword_patterns() -> HashMap<SecretType, Vec<Regex>> {
        let mut map: HashMap<SecretType, Vec<Regex>> = HashMap::new();

        // Assignment patterns for environment variables and config. The
        // key list is the shared ASSIGNMENT_KEY_TYPES table, also used by
        // the redaction engine's assignment patterns; the regexes are the
        // shared once-compiled ASSIGNMENT_DETECTION_REGEXES (W-17).
        for ((_, secret_type), pattern) in ASSIGNMENT_KEY_TYPES
            .iter()
            .zip(ASSIGNMENT_DETECTION_REGEXES.iter())
        {
            map.entry(*secret_type).or_default().push(pattern.clone());
        }

        // Generic assignment/header shapes (JSON, export, colon,
        // bearer, cookie) under arbitrary secret-bearing key names.
        for (spec, pattern) in GENERIC_ASSIGNMENT_SPECS
            .iter()
            .zip(GENERIC_ASSIGNMENT_REGEXES.iter())
        {
            map.entry(spec.secret_type)
                .or_default()
                .push(pattern.clone());
        }

        map
    }

    /// Classify a single secret value
    pub fn classify(&self, value: &str) -> SecretType {
        for pattern in &self.patterns {
            if pattern.pattern.is_match(value) {
                return pattern.secret_type;
            }
        }
        SecretType::Unknown
    }

    /// Scan text for all secret occurrences
    pub fn scan(&self, text: &str) -> Vec<SecretDetection> {
        let mut detections = Vec::new();

        // Direct pattern matches
        for pattern in &self.patterns {
            for mat in pattern.pattern.find_iter(text) {
                detections.push(SecretDetection {
                    secret_type: pattern.secret_type,
                    pattern: pattern.pattern.as_str().to_string(),
                    location: mat.start(),
                    length: mat.len(),
                    confidence: pattern.confidence,
                });
            }
        }

        // Keyword-based matches (lower confidence, more context needed)
        for (secret_type, patterns) in &self.keyword_patterns {
            for pattern in patterns {
                for mat in pattern.find_iter(text) {
                    detections.push(SecretDetection {
                        secret_type: *secret_type,
                        pattern: pattern.as_str().to_string(),
                        location: mat.start(),
                        length: mat.len(),
                        confidence: 0.6, // Lower confidence for keyword-based
                    });
                }
            }
        }

        // Sort by location
        detections.sort_by_key(|d| d.location);
        detections
    }
}

/// Global patterns for easy access
pub static SECRET_PATTERNS: OnceLock<Vec<SecretPattern>> = OnceLock::new();

/// Classify a secret value using global patterns
pub fn classify_secret(value: &str) -> SecretType {
    let patterns = SECRET_PATTERNS.get_or_init(SecretClassifier::direct_patterns);
    for pattern in patterns {
        if pattern.pattern.is_match(value) {
            return pattern.secret_type;
        }
    }
    SecretType::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_classify_anthropic_key() {
        let classifier = SecretClassifier::new();
        assert_eq!(
            classifier.classify("sk-ant-oat01-abcdefghijklmnopqrstuvwxyz"),
            SecretType::AnthropicApiKey
        );
    }

    #[test]
    fn test_classify_openai_key() {
        let classifier = SecretClassifier::new();
        assert_eq!(
            classifier.classify("sk-abcdefghijklmnopqrstuvwxyz123456789012345678901234"),
            SecretType::OpenAIApiKey
        );
    }

    #[test]
    fn test_classify_github_token() {
        let classifier = SecretClassifier::new();
        assert_eq!(
            classifier.classify("ghp_abcdefghijklmnopqrstuvwxyz123456"),
            SecretType::GitHubToken
        );
    }

    #[test]
    fn test_scan_finds_multiple_secrets() {
        let classifier = SecretClassifier::new();
        let text = "Key1: sk-ant-oat01-abcdefghijklmnopqrstuvwxyz Key2: ghp_abcdefghijklmnopqrstuvwxyz123456";
        let detections = classifier.scan(text);
        assert_eq!(detections.len(), 2);
        assert_eq!(detections[0].secret_type, SecretType::AnthropicApiKey);
        assert_eq!(detections[1].secret_type, SecretType::GitHubToken);
    }

    #[test]
    fn test_scan_finds_generic_assignment_shapes() {
        let classifier = SecretClassifier::new();
        for text in [
            r#"{"api_key": "abc123secret"}"#,
            "export MY_CUSTOM_TOKEN=tok-value-123",
            "x-api-key: abc123def456",
            "Authorization: Bearer abc123def456",
            "Cookie: session=abc123; theme=dark",
        ] {
            assert!(
                !classifier.scan(text).is_empty(),
                "no detection for {text:?}"
            );
        }
        for text in ["token_count=12345678", "Password: required for login"] {
            assert!(
                classifier.scan(text).is_empty(),
                "benign text detected: {text:?}"
            );
        }
    }

    #[test]
    fn test_private_key_detection() {
        let classifier = SecretClassifier::new();
        let key =
            "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA...\n-----END RSA PRIVATE KEY-----";
        assert_eq!(classifier.classify(key), SecretType::PrivateKey);
    }

    #[test]
    fn test_jwt_detection() {
        let classifier = SecretClassifier::new();
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiaWF0IjoxNTE2MjM5MDIyfQ.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
        assert_eq!(classifier.classify(jwt), SecretType::JwtToken);
    }
}

#[cfg(test)]
#[path = "detection_panic_regressions.rs"]
mod panic_regressions;
