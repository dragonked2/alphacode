//! Payload mutation engine for authorized WAF / filter bypass testing.
//!
//! The bypass catalog ([`super::bypass`]) names *families* of evasion
//! tradecraft; this module turns one observed payload or token into the
//! concrete, bounded set of encodings those families actually send. It exists
//! because a technique that the operator still has to hand-encode is a
//! technique that, half the time, never gets sent at all — and hand-encoding is
//! exactly where double URL-encoding, overlong UTF-8 and charset tricks are
//! applied inconsistently or with a typo.
//!
//! Every generator is deterministic (same input -> same ordered output), so a
//! variant set can be recorded, replayed and diffed. Each variant carries the
//! benign control it must be paired with: an encoding bypass is only meaningful
//! as a *differential* against a request the control lets through unaided.
//!
//! Scope: content generators only. They build strings; they never send a
//! request. Gating (scope, pacing, authorization, state-change limits) stays in
//! the probe layer, and nothing here changes that a bypass must be proven with
//! an observed differential before it is a finding.

use serde::{Deserialize, Serialize};

use super::finding::VulnerabilityClass;

/// Upper bound on variants returned by [`mutate_all`] for one payload. A
/// mutation set that grows without a bound is a fuzzing loop, not a shortlist.
pub const MAX_VARIANTS: usize = 64;

/// The encoding / obfuscation family a variant belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutationFamily {
    /// Percent-encoding applied once, twice, or with mixed-case hex digits.
    UrlEncoding,
    /// Overlong (non-shortest) UTF-8 sequences for separators and dots.
    UnicodeOverlong,
    /// Keyword case-toggling and inline-comment splitting for interpreters.
    CaseAndComment,
    /// Whitespace and separator substitution in SQL-like grammars.
    WhitespaceSwap,
    /// HTML entity / numeric character reference forms.
    HtmlEntity,
    /// Non-UTF-8 charset encodings (UTF-7) of the same characters.
    Charset,
    /// Duplicate parameters the WAF and the backend resolve differently.
    ParameterPollution,
    /// Non-dotted-decimal IPv4 forms of an address literal.
    IpObfuscation,
    /// Traversal tokens with alternate separators and encodings.
    PathTraversal,
    /// JSON shape / type changes that dodge a literal signature.
    JsonShape,
    /// NUL / truncation tokens that cut a signature short.
    NullTruncation,
}

impl MutationFamily {
    /// Stable wire name used in reports and cross-links.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UrlEncoding => "url_encoding",
            Self::UnicodeOverlong => "unicode_overlong",
            Self::CaseAndComment => "case_and_comment",
            Self::WhitespaceSwap => "whitespace_swap",
            Self::HtmlEntity => "html_entity",
            Self::Charset => "charset",
            Self::ParameterPollution => "parameter_pollution",
            Self::IpObfuscation => "ip_obfuscation",
            Self::PathTraversal => "path_traversal",
            Self::JsonShape => "json_shape",
            Self::NullTruncation => "null_truncation",
        }
    }

    /// Ids in the curated bypass catalog ([`super::bypass::CATALOG`]) that this
    /// family implements. Empty when the family is an encoding primitive the
    /// catalog does not name as its own technique. Every returned id is
    /// guaranteed to resolve through [`super::bypass::find`] (asserted in
    /// tests), so a routed skill always has a real catalog entry behind it.
    pub fn catalog_ids(self) -> &'static [&'static str] {
        match self {
            Self::UrlEncoding => &["double_url_encoding"],
            Self::UnicodeOverlong => &["unicode_overlong_utf8"],
            Self::Charset => &["charset_bypass"],
            Self::ParameterPollution => &["http_parameter_pollution"],
            Self::IpObfuscation => &["ip_obfuscation"],
            Self::JsonShape => &["json_shape_bypass"],
            Self::CaseAndComment | Self::WhitespaceSwap => &["double_url_encoding"],
            Self::PathTraversal | Self::NullTruncation => &["double_url_encoding"],
            Self::HtmlEntity => &[],
        }
    }

    /// The skill reference that teaches this family, for routing.
    pub fn skill_hint(self) -> &'static str {
        match self {
            Self::ParameterPollution => "hunt-api",
            Self::IpObfuscation => "hunt-ssrf-advanced",
            Self::JsonShape => "hunt-api",
            Self::PathTraversal | Self::NullTruncation => "hunt-path-traversal",
            Self::CaseAndComment | Self::WhitespaceSwap | Self::HtmlEntity => "hunt-xss",
            Self::UrlEncoding | Self::UnicodeOverlong | Self::Charset => "advanced-techniques",
        }
    }
}

/// One concrete encoding of a payload, with the control it must be paired to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PayloadVariant {
    /// The bytes to send.
    pub payload: String,
    /// Family this encoding belongs to.
    pub family: MutationFamily,
    /// Short, stable label for the specific transform (`double_percent`,
    /// `overlong_separator`, ...).
    pub technique: &'static str,
    /// Why a WAF might miss it while the backend still acts on it.
    pub rationale: &'static str,
    /// The un-encoded (or single-encoded) request this variant is diffed
    /// against. A response difference that also appears here is not a bypass.
    pub benign_control: String,
}

/// Which encoding families to apply for a given vulnerability class. Trying
/// every family against every payload wastes requests and blurs the result;
/// the class narrows the families whose backend semantics can actually apply.
pub fn families_for_class(class: &VulnerabilityClass) -> Vec<MutationFamily> {
    use VulnerabilityClass as C;
    let all = || {
        vec![
            MutationFamily::UrlEncoding,
            MutationFamily::UnicodeOverlong,
            MutationFamily::CaseAndComment,
            MutationFamily::WhitespaceSwap,
            MutationFamily::HtmlEntity,
            MutationFamily::Charset,
            MutationFamily::ParameterPollution,
            MutationFamily::NullTruncation,
        ]
    };
    match class {
        C::SqlInjection | C::NoSqlInjection => vec![
            MutationFamily::CaseAndComment,
            MutationFamily::WhitespaceSwap,
            MutationFamily::UrlEncoding,
            MutationFamily::ParameterPollution,
            MutationFamily::NullTruncation,
            MutationFamily::JsonShape,
        ],
        C::Xss | C::DomXss | C::TemplateInjection | C::Ssti => vec![
            MutationFamily::HtmlEntity,
            MutationFamily::UrlEncoding,
            MutationFamily::CaseAndComment,
            MutationFamily::Charset,
            MutationFamily::UnicodeOverlong,
        ],
        C::PathTraversal | C::Lfi | C::SymlinkAttack => vec![
            MutationFamily::PathTraversal,
            MutationFamily::UrlEncoding,
            MutationFamily::UnicodeOverlong,
            MutationFamily::NullTruncation,
        ],
        C::Ssrf | C::ServerSideRequestForgery => vec![
            MutationFamily::IpObfuscation,
            MutationFamily::UrlEncoding,
            MutationFamily::CaseAndComment,
        ],
        C::CommandInjection => vec![
            MutationFamily::WhitespaceSwap,
            MutationFamily::UrlEncoding,
            MutationFamily::CaseAndComment,
            MutationFamily::NullTruncation,
        ],
        C::WafBypass | C::FilterBypass | C::EncodingBypass | C::ImproperInputValidation => all(),
        _ => vec![
            MutationFamily::UrlEncoding,
            MutationFamily::CaseAndComment,
            MutationFamily::ParameterPollution,
        ],
    }
}

/// Context that steers which families are worth generating for a payload.
#[derive(Clone, Debug)]
pub struct MutationContext {
    /// Vulnerability class under test, used to shortlist families.
    pub class: VulnerabilityClass,
    /// The parameter name the payload travels in (for parameter pollution).
    pub parameter: Option<String>,
    /// The request body shape, when JSON, used for JSON-shape variants.
    pub json_body: bool,
}

impl MutationContext {
    pub fn new(class: VulnerabilityClass) -> Self {
        Self {
            class,
            parameter: None,
            json_body: false,
        }
    }

    pub fn with_parameter(mut self, parameter: impl Into<String>) -> Self {
        self.parameter = Some(parameter.into());
        self
    }

    pub fn with_json_body(mut self, json_body: bool) -> Self {
        self.json_body = json_body;
        self
    }
}

/// Percent-encode every byte of `payload`.
fn percent_encode_all(payload: &str) -> String {
    payload
        .bytes()
        .map(|byte| format!("%{byte:02X}"))
        .collect::<String>()
}

/// Percent-encode the reserved characters that WAF signatures key on, leaving
/// benign characters readable so the request still looks ordinary.
fn percent_encode_reserved(payload: &str) -> String {
    const RESERVED: &[u8] = b"./\\'\"<>(){}[];:=&|%#?*";
    payload
        .bytes()
        .map(|byte| {
            if RESERVED.contains(&byte) {
                format!("%{byte:02X}")
            } else {
                (byte as char).to_string()
            }
        })
        .collect()
}

/// Encode once, then encode the `%` of that result again: the classic
/// double-encoding a single-decode WAF misses.
fn double_percent_encode(payload: &str) -> String {
    let once = percent_encode_reserved(payload);
    once.replace('%', "%25")
}

/// Mixed-case hex digits defeat case-sensitive signature normalisation.
fn mixed_case_percent_encode(payload: &str) -> String {
    const RESERVED: &[u8] = b"./\\'\"<>(){}[];:=&|%#?*";
    let mut lower = false;
    payload
        .bytes()
        .map(|byte| {
            if RESERVED.contains(&byte) {
                lower = !lower;
                if lower {
                    format!("%{byte:02x}")
                } else {
                    format!("%{byte:02X}")
                }
            } else {
                (byte as char).to_string()
            }
        })
        .collect()
}

/// Overlong UTF-8 encodings of the ASCII characters that matter for
/// traversal, separators and dots. Each char maps to its historical
/// two-byte overlong form, percent-encoded.
fn overlong_utf8(payload: &str) -> String {
    payload
        .chars()
        .map(|ch| match ch {
            '/' => "%c0%af".to_string(),
            '\\' => "%c0%5c".to_string(),
            '.' => "%c0%ae".to_string(),
            ' ' => "%c0%a0".to_string(),
            _ => ch.to_string(),
        })
        .collect()
}

/// Toggle the case of alphabetic characters: `UNION` -> `UnIoN`. Signature
/// matchers that lowercase before comparing are unaffected; those that do not
/// are the target.
fn toggle_case(payload: &str) -> String {
    payload
        .chars()
        .enumerate()
        .map(|(index, ch)| {
            if index % 2 == 0 {
                ch.to_ascii_uppercase()
            } else {
                ch.to_ascii_lowercase()
            }
        })
        .collect()
}

/// Split a SQL keyword with an inline comment: `UNION SELECT` ->
/// `UN/**/ION/**/SELECT`, or `UNION/**/SELECT` when no space is present.
fn comment_split(payload: &str) -> String {
    const KEYWORDS: &[&str] = &[
        "UNION",
        "SELECT",
        "WHERE",
        "FROM",
        "ORDER",
        "GROUP",
        "CONCAT",
        "EXEC",
        "WAITFOR",
        "SLEEP",
        "BENCHMARK",
    ];
    let mut out = payload.to_string();
    for keyword in KEYWORDS {
        let mut search_from = 0;
        while let Some(relative) = out[search_from..].to_uppercase().find(keyword) {
            let start = search_from + relative;
            let split = start + keyword.len() / 2;
            if split <= out.len() && out.is_char_boundary(split) {
                out.replace_range(split..split, "/**/");
                search_from = split + 4;
            } else {
                break;
            }
        }
    }
    // Separate bare whitespace between tokens with comments as well.
    out.replace(' ', "/**/")
}

/// Replace ASCII spaces with representations an interpreter accepts but a
/// naive signature does not: tabs, newlines, comments, and form feeds.
fn whitespace_swap(payload: &str) -> Vec<String> {
    vec![
        payload.replace(' ', "/**/"),
        payload.replace(' ', "\t"),
        payload.replace(' ', "%09"),
        payload.replace(' ', "%0a"),
    ]
}

/// HTML-encode the characters that terminate or open a tag/attribute so a
/// browser (or a double-decoding sink) still interprets them.
fn html_entity(payload: &str) -> String {
    payload
        .chars()
        .map(|ch| match ch {
            '<' => "&lt;".to_string(),
            '>' => "&gt;".to_string(),
            '"' => "&quot;".to_string(),
            '\'' => "&#39;".to_string(),
            '(' => "&#40;".to_string(),
            ')' => "&#41;".to_string(),
            _ => ch.to_string(),
        })
        .collect()
}

/// Encode the payload in UTF-7 (the `+...-` shifted form browsers historically
/// honoured from a `charset=utf-7` declaration). Non-ASCII and the characters
/// a WAF matches are shifted; ASCII in the first set passes through.
fn utf7_encode(payload: &str) -> String {
    // Only the characters a tag/script payload needs are shifted; the rest are
    // left as their direct UTF-7 set-D characters so the result stays readable.
    const DIRECT: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789'(),-./:?";
    let mut out = String::new();
    let mut shifted: Vec<u16> = Vec::new();
    let flush = |shifted: &mut Vec<u16>, out: &mut String| {
        if shifted.is_empty() {
            return;
        }
        out.push('+');
        out.push_str(&base64_utf16be(shifted));
        out.push('-');
        shifted.clear();
    };
    for ch in payload.chars() {
        if ch.is_ascii() && DIRECT.contains(ch) {
            flush(&mut shifted, &mut out);
            out.push(ch);
        } else {
            shifted.push(ch as u16);
        }
    }
    flush(&mut shifted, &mut out);
    out
}

/// Base64 of the big-endian UTF-16 encoding of `units` (no padding needed for
/// the UTF-7 shifted form, but padding is harmless and simpler to keep).
fn base64_utf16be(units: &[u16]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bytes = Vec::with_capacity(units.len() * 2);
    for unit in units {
        bytes.push((unit >> 8) as u8);
        bytes.push((unit & 0xff) as u8);
    }
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[((triple >> 18) & 0x3f) as usize] as char);
        out.push(ALPHABET[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[((triple >> 6) & 0x3f) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(triple & 0x3f) as usize] as char);
        }
    }
    out
}

/// Non-dotted-decimal forms of an IPv4 literal, for SSRF filter bypass.
pub fn ip_obfuscations(ipv4: [u8; 4]) -> Vec<(&'static str, String)> {
    let dword = u32::from_be_bytes(ipv4);
    vec![
        ("dword", format!("{dword}")),
        ("hex", format!("0x{dword:08x}")),
        (
            "octal",
            format!(
                "0{:o}.0{:o}.0{:o}.0{:o}",
                ipv4[0], ipv4[1], ipv4[2], ipv4[3]
            ),
        ),
        ("octal_dword", format!("0{:o}", dword)),
    ]
}

/// Alternate traversal spellings that survive a filter that only strips a
/// literal `../`.
fn traversal_variants(payload: &str) -> Vec<(&'static str, String)> {
    vec![
        ("dotdot_slash", "../".to_string()),
        ("dotdot_backslash", "..\\".to_string()),
        ("encoded", "%2e%2e%2f".to_string()),
        ("double_encoded", "%252e%252e%252f".to_string()),
        ("overlong", "%c0%ae%c0%ae%c0%af".to_string()),
        ("mixed_sep", "..%2f".to_string()),
        ("dotdot_semicolon", "..;/".to_string()),
        ("recursive_strip", "....//".to_string()),
        ("utf8_dot_variants", "%uff0e%uff0e%u2215".to_string()),
    ]
    .into_iter()
    .filter_map(|(name, token)| {
        // Keep only the spelling that the payload actually contains a
        // traversal token to replace, else return the payload unchanged once.
        if payload.contains("../") {
            Some((name, payload.replace("../", &token)))
        } else {
            None
        }
    })
    .collect()
}

/// JSON re-shapings of a payload token that dodge a literal signature.
fn json_shape_variants(payload: &str) -> Vec<(&'static str, String)> {
    let trimmed = payload.trim();
    let mut out = Vec::new();
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        out.push(("array_wrap", format!("[{trimmed}]")));
        out.push(("nested_wrap", format!("{{\"data\":{trimmed}}}")));
    }
    // Quote a bare boolean/number so a `true`/`1` signature misses it.
    if trimmed == "true" || trimmed == "false" {
        out.push(("quoted_bool", format!("\"{trimmed}\"")));
    }
    if trimmed.chars().all(|c| c.is_ascii_digit()) && !trimmed.is_empty() {
        out.push(("quoted_number", format!("\"{trimmed}\"")));
        out.push(("float_number", format!("{trimmed}.0")));
    }
    out
}

/// Generate the bounded, deterministic set of variants for `payload`.
///
/// `control` is the un-mutated request the variants are diffed against; it is
/// copied into every [`PayloadVariant::benign_control`]. Families are chosen by
/// [`families_for_class`] unless the caller overrides with `families`.
pub fn mutate_all(
    payload: &str,
    context: &MutationContext,
    control: &str,
    families: Option<&[MutationFamily]>,
) -> Vec<PayloadVariant> {
    let selected = families
        .map(|f| f.to_vec())
        .unwrap_or_else(|| families_for_class(&context.class));

    let mut variants: Vec<PayloadVariant> = Vec::new();
    let mut push = |payload: String,
                    family: MutationFamily,
                    technique: &'static str,
                    rationale: &'static str| {
        if payload != control && variants.len() < MAX_VARIANTS {
            variants.push(PayloadVariant {
                payload,
                family,
                technique,
                rationale,
                benign_control: control.to_string(),
            });
        }
    };

    for family in selected {
        match family {
            MutationFamily::UrlEncoding => {
                push(
                    percent_encode_reserved(payload),
                    family,
                    "percent_reserved",
                    "Percent-encode reserved characters so a signature on the raw token misses.",
                );
                push(
                    double_percent_encode(payload),
                    family,
                    "double_percent",
                    "A WAF that decodes once sees inert %25 while the backend decodes twice.",
                );
                push(
                    mixed_case_percent_encode(payload),
                    family,
                    "mixed_case_percent",
                    "Mixed-case hex digits defeat case-sensitive signature normalisation.",
                );
                push(
                    percent_encode_all(payload),
                    family,
                    "percent_all",
                    "Full percent-encoding leaves no plaintext signature to match.",
                );
            }
            MutationFamily::UnicodeOverlong => {
                push(
                    overlong_utf8(payload),
                    family,
                    "overlong_separator",
                    "Overlong UTF-8 for `/` and `.` is missed by ASCII matchers.",
                );
            }
            MutationFamily::CaseAndComment => {
                push(
                    toggle_case(payload),
                    family,
                    "toggle_case",
                    "Keyword case-toggling defeats case-sensitive signature matching.",
                );
                push(
                    comment_split(payload),
                    family,
                    "comment_split",
                    "Inline comments break keyword signatures while the parser still concatenates.",
                );
            }
            MutationFamily::WhitespaceSwap => {
                for (index, swapped) in whitespace_swap(payload).into_iter().enumerate() {
                    let technique = [
                        "comment_space",
                        "tab_space",
                        "encoded_tab",
                        "encoded_newline",
                    ][index.min(3)];
                    push(
                        swapped,
                        family,
                        technique,
                        "A whitespace spelling a signature does not normalise into a plain space.",
                    );
                }
            }
            MutationFamily::HtmlEntity => {
                push(
                    html_entity(payload),
                    family,
                    "html_entity",
                    "Entity-encoded tag/attribute characters decode in a browser sink but not a signature.",
                );
            }
            MutationFamily::Charset => {
                push(
                    utf7_encode(payload),
                    family,
                    "utf7_shifted",
                    "A charset the WAF does not normalise (UTF-7) re-encodes the payload invisibly.",
                );
            }
            MutationFamily::ParameterPollution => {
                if let Some(parameter) = &context.parameter {
                    // The WAF may act on the first value while the backend
                    // takes the last (or concatenates). Both orders are sent.
                    push(
                        format!("{parameter}=benign&{parameter}={payload}"),
                        family,
                        "hpp_last_wins",
                        "Duplicate parameter: the WAF reads the first value, the backend the last.",
                    );
                    push(
                        format!("{parameter}={payload}&{parameter}=benign"),
                        family,
                        "hpp_first_wins",
                        "Duplicate parameter: the WAF reads the last value, the backend the first.",
                    );
                }
            }
            MutationFamily::IpObfuscation => {
                for (technique, token) in ip_obfuscations([127, 0, 0, 1]) {
                    // Only meaningful when the payload references a host.
                    if payload.contains("127.0.0.1") {
                        push(
                            payload.replace("127.0.0.1", &token),
                            family,
                            match technique {
                                "dword" => "ip_dword",
                                "hex" => "ip_hex",
                                "octal" => "ip_octal",
                                _ => "ip_octal_dword",
                            },
                            "Non-dotted-decimal IPv4 reaches the same host but dodges a string allowlist.",
                        );
                    }
                }
            }
            MutationFamily::PathTraversal => {
                for (technique, mutated) in traversal_variants(payload) {
                    let label: &'static str = match technique {
                        "dotdot_slash" => "dotdot_slash",
                        "dotdot_backslash" => "dotdot_backslash",
                        "encoded" => "traversal_encoded",
                        "double_encoded" => "traversal_double_encoded",
                        "overlong" => "traversal_overlong",
                        "mixed_sep" => "traversal_mixed_sep",
                        "dotdot_semicolon" => "traversal_semicolon",
                        "recursive_strip" => "traversal_recursive",
                        _ => "traversal_unicode",
                    };
                    push(
                        mutated,
                        family,
                        label,
                        "A traversal spelling a single-pass filter fails to normalise.",
                    );
                }
            }
            MutationFamily::JsonShape => {
                for (technique, mutated) in json_shape_variants(payload) {
                    let label: &'static str = match technique {
                        "array_wrap" => "json_array_wrap",
                        "nested_wrap" => "json_nested_wrap",
                        "quoted_bool" => "json_quoted_bool",
                        "quoted_number" => "json_quoted_number",
                        _ => "json_float_number",
                    };
                    push(
                        mutated,
                        family,
                        label,
                        "A JSON shape a literal signature does not match but the parser accepts.",
                    );
                }
            }
            MutationFamily::NullTruncation => {
                push(
                    format!("{payload}%00"),
                    family,
                    "nul_suffix",
                    "A trailing NUL can truncate a signature while the sink reads the prefix.",
                );
                push(
                    format!("{payload}%00.png"),
                    family,
                    "nul_extension",
                    "A NUL before a benign extension truncates a suffix-based check.",
                );
            }
        }
    }

    variants
}

/// Compact one-line rendering for reports: `technique (family): payload`.
pub fn render_variant_line(variant: &PayloadVariant) -> String {
    format!(
        "{} [{}]: {}",
        variant.technique,
        variant.family.as_str(),
        variant.payload
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_ids_always_resolve_to_real_techniques() {
        for family in [
            MutationFamily::UrlEncoding,
            MutationFamily::UnicodeOverlong,
            MutationFamily::CaseAndComment,
            MutationFamily::WhitespaceSwap,
            MutationFamily::HtmlEntity,
            MutationFamily::Charset,
            MutationFamily::ParameterPollution,
            MutationFamily::IpObfuscation,
            MutationFamily::PathTraversal,
            MutationFamily::JsonShape,
            MutationFamily::NullTruncation,
        ] {
            for id in family.catalog_ids() {
                assert!(
                    super::super::bypass::find(id).is_some(),
                    "family {family:?} names catalog id {id:?} that does not exist"
                );
            }
        }
    }

    #[test]
    fn variants_are_deterministic_and_bounded() {
        let context = MutationContext::new(VulnerabilityClass::WafBypass)
            .with_parameter("id")
            .with_json_body(true);
        let first = mutate_all("../../etc/passwd", &context, "GET /safe", None);
        let second = mutate_all("../../etc/passwd", &context, "GET /safe", None);
        assert_eq!(first, second, "mutation set must be deterministic");
        assert!(!first.is_empty());
        assert!(first.len() <= MAX_VARIANTS, "mutation set must be bounded");
    }

    #[test]
    fn no_variant_equals_its_own_benign_control() {
        let context = MutationContext::new(VulnerabilityClass::SqlInjection).with_parameter("q");
        for payload in [
            "' OR 1=1--",
            "<script>alert(1)</script>",
            "../../etc/passwd",
        ] {
            let variants = mutate_all(payload, &context, payload, None);
            for variant in &variants {
                assert_ne!(
                    variant.payload, variant.benign_control,
                    "a variant identical to its control cannot prove a bypass"
                );
            }
        }
    }

    #[test]
    fn double_encoding_produces_the_classic_token() {
        let context = MutationContext::new(VulnerabilityClass::PathTraversal);
        let variants = mutate_all("../", &context, "GET /safe", None);
        assert!(
            variants
                .iter()
                .any(|v| v.payload.contains("%252e%252e%252f") || v.payload.contains("%252f")),
            "expected a double-encoded traversal token, got {:?}",
            variants.iter().map(|v| &v.payload).collect::<Vec<_>>()
        );
    }

    #[test]
    fn json_shape_wraps_objects() {
        let context = MutationContext::new(VulnerabilityClass::MassAssignment).with_json_body(true);
        let variants = mutate_all(
            "{\"role\":\"admin\"}",
            &context,
            "POST /user",
            Some(&[MutationFamily::JsonShape]),
        );
        assert!(variants.iter().any(|v| v.payload.starts_with('[')));
        assert!(variants.iter().any(|v| v.payload.contains("\"data\"")));
    }

    #[test]
    fn class_shortlists_families() {
        let ssrf = families_for_class(&VulnerabilityClass::Ssrf);
        assert!(ssrf.contains(&MutationFamily::IpObfuscation));
        assert!(!ssrf.contains(&MutationFamily::HtmlEntity));
        let xss = families_for_class(&VulnerabilityClass::Xss);
        assert!(xss.contains(&MutationFamily::HtmlEntity));
        assert!(!xss.contains(&MutationFamily::IpObfuscation));
    }

    #[test]
    fn ip_obfuscations_all_reach_localhost() {
        let forms = ip_obfuscations([127, 0, 0, 1]);
        let dword = 127u32 * 16_777_216 + 1;
        assert!(
            forms
                .iter()
                .any(|(name, v)| *name == "dword" && v == &dword.to_string())
        );
        assert!(
            forms
                .iter()
                .any(|(name, v)| *name == "hex" && v.starts_with("0x"))
        );
    }
}
