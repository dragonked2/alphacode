//! Output-language pinning and drift detection.
//!
//! A session has one working language. The operator declares it in their own
//! messages, and the assistant is expected to stay there. In practice it drifted:
//! an English engagement leaked Chinese fragments and European spellings into
//! deliverables, and nothing noticed until the operator complained. The defect is
//! not "the model cannot write English" — it is that no layer in the harness
//! treated language as a property of the session that can be *checked*.
//!
//! This module makes language checkable, in two halves:
//!
//! * [`declared_output_language`] resolves the session's language: an explicit
//!   operator setting ([`crate::config::config`] `agents.output_language` /
//!   `ALPHACODE_OUTPUT_LANGUAGE`) wins; otherwise it is inferred from the
//!   operator's own prose, so the common case needs no configuration at all.
//! * [`language_violations`] scans completed prose for tokens written in a script
//!   the declared language does not use, ignoring quoted artifacts (code fences,
//!   inline code, quoted spans, URLs, paths) where another script is expected.
//!
//! The check is deliberately script-based rather than dictionary-based. Script is
//! unambiguous and cheap to detect; a Han token in a Latin session is a language
//! violation with no judgment call required. Latin is always permitted, because
//! technical prose in every language is full of Latin identifiers.
//!
//! This is a *correction* signal, not a hard failure: the caller reports the
//! violations and lets the model rewrite, and a report that still drifts is
//! recorded as unverified rather than silently accepted or silently dropped.

use serde::{Deserialize, Serialize};

/// A Unicode script this harness distinguishes for language checking.
///
/// Only the scripts that actually appeared in the observed drift (CJK) plus the
/// major writing systems a session could legitimately be conducted in. Scripts
/// outside this list (Armenian, Georgian, Ethiopic, ...) carry no [`Script`]
/// value and therefore never trigger a violation: an unknown script produces a
/// false negative, never a false accusation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Script {
    Latin,
    Greek,
    Cyrillic,
    Hebrew,
    Arabic,
    Devanagari,
    Bengali,
    Thai,
    Han,
    Kana,
    Hangul,
}

impl Script {
    /// Stable lowercase name used in messages and serialized reports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Latin => "latin",
            Self::Greek => "greek",
            Self::Cyrillic => "cyrillic",
            Self::Hebrew => "hebrew",
            Self::Arabic => "arabic",
            Self::Devanagari => "devanagari",
            Self::Bengali => "bengali",
            Self::Thai => "thai",
            Self::Han => "han",
            Self::Kana => "kana",
            Self::Hangul => "hangul",
        }
    }
}

/// The script a character is written in, when it is one this harness tracks.
///
/// Combining marks and punctuation inside a script block are attributed to that
/// block, so a vowel sign is not read as a separate script from its base letter.
pub fn script_of(c: char) -> Option<Script> {
    let cp = c as u32;
    match cp {
        // Latin: basic, Latin-1 supplement letters, Latin Extended-A/B, and the
        // addition block. Digits/punctuation are filtered by the caller.
        0x0041..=0x005A | 0x0061..=0x007A | 0x00C0..=0x024F | 0x1E00..=0x1EFF => {
            Some(Script::Latin)
        }
        0x0370..=0x03FF | 0x1F00..=0x1FFF => Some(Script::Greek),
        0x0400..=0x052F | 0x2DE0..=0x2DFF | 0xA640..=0xA69F => Some(Script::Cyrillic),
        0x0590..=0x05FF | 0xFB1D..=0xFB4F => Some(Script::Hebrew),
        0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF => {
            Some(Script::Arabic)
        }
        0x0900..=0x097F | 0xA8E0..=0xA8FF => Some(Script::Devanagari),
        0x0980..=0x09FF => Some(Script::Bengali),
        0x0E00..=0x0E7F => Some(Script::Thai),
        0x3040..=0x309F | 0x31F0..=0x31FF | 0xFF66..=0xFF9F => Some(Script::Kana),
        0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xAC00..=0xD7AF | 0xD7B0..=0xD7FF => {
            Some(Script::Hangul)
        }
        // Han: radicals, extension A, the main CJK block, compatibility
        // ideographs, and the supplementary planes (surrogate-decoded here).
        0x2E80..=0x2EFF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xF900..=0xFAFF
        | 0x20000..=0x2FA1F => Some(Script::Han),
        _ => None,
    }
}

/// Normalize a language tag to its lowercase primary subtag (`en-US` -> `en`).
pub fn primary_subtag(tag: &str) -> String {
    tag.trim()
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

/// Scripts a declared language legitimately uses.
///
/// Latin is included for every language: identifiers, product names and code
/// symbols are Latin in all of them, so flagging Latin would flag everything and
/// teach the operator to ignore the check. An unknown tag yields `[Latin]` plus
/// nothing else, which is the conservative reading — only a non-Latin script
/// drift is reported, and an unrecognized language gets the same protection an
/// English session does.
pub fn allowed_scripts(language_tag: &str) -> Vec<Script> {
    let mut scripts = vec![Script::Latin];
    let mut add = |s: Script| {
        if !scripts.contains(&s) {
            scripts.push(s);
        }
    };
    match primary_subtag(language_tag).as_str() {
        "el" => add(Script::Greek),
        "ru" | "uk" | "bg" | "sr" | "mk" | "be" | "kk" | "ky" | "mn" | "tg" | "ab" | "os"
        | "ce" | "cv" | "ba" | "tt" | "sah" | "udm" | "xal" => add(Script::Cyrillic),
        "he" | "iw" => add(Script::Hebrew),
        "ar" | "fa" | "ur" | "ps" | "sd" | "ug" | "ku" | "ckb" | "yi" => add(Script::Arabic),
        "hi" | "mr" | "ne" | "sa" | "kok" | "mai" => add(Script::Devanagari),
        "bn" | "as" => add(Script::Bengali),
        "th" => add(Script::Thai),
        "zh" | "cmn" | "yue" | "wuu" | "nan" => add(Script::Han),
        "ja" => {
            add(Script::Han);
            add(Script::Kana);
        }
        "ko" => {
            add(Script::Hangul);
            add(Script::Han);
        }
        _ => {}
    }
    scripts
}

/// Dominant script of `text`, when a script appears often enough to be the
/// session's language rather than a stray symbol.
///
/// `min_occurrences` exists so one quoted word or one emoji-adjacent glyph cannot
/// declare a whole session's language. Latin never wins this vote: the caller uses
/// it to find a *non-Latin* session language, and Latin is already the default.
pub fn dominant_non_latin_script(text: &str, min_occurrences: usize) -> Option<Script> {
    let mut counts: std::collections::BTreeMap<Script, usize> = std::collections::BTreeMap::new();
    for c in text.chars() {
        if let Some(script) = script_of(c)
            && script != Script::Latin
        {
            *counts.entry(script).or_default() += 1;
        }
    }
    let (script, count) = counts
        .into_iter()
        .max_by_key(|&(script, count)| (count, script))?;
    (count >= min_occurrences).then_some(script)
}

/// Language tag implied by a dominant script, for inferring the session language
/// from the operator's own prose.
pub fn tag_for_script(script: Script) -> &'static str {
    match script {
        Script::Latin => "en",
        Script::Greek => "el",
        Script::Cyrillic => "ru",
        Script::Hebrew => "he",
        Script::Arabic => "ar",
        Script::Devanagari => "hi",
        Script::Bengali => "bn",
        Script::Thai => "th",
        Script::Han => "zh",
        Script::Kana => "ja",
        Script::Hangul => "ko",
    }
}

/// The operator's explicit output-language setting, if any.
///
/// Unset or `"auto"` means "follow the operator's own language", which is the
/// shipped default and preserves the historical behavior for multilingual use.
pub fn declared_output_language() -> Option<String> {
    crate::config::config()
        .agents
        .output_language
        .as_deref()
        .map(str::trim)
        .filter(|tag| !tag.is_empty() && !tag.eq_ignore_ascii_case("auto"))
        .map(str::to_string)
}

/// One language violation: a token written in a script the session does not use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanguageViolation {
    /// The offending token, trimmed of surrounding punctuation.
    pub token: String,
    /// Script the token is written in.
    pub script: &'static str,
    /// Language the session declared.
    pub declared: String,
}

/// Strip regions where another language or script is *expected*.
///
/// Fenced code blocks, inline code spans, and quoted spans are artifacts: a
/// report is allowed to quote a foreign-language error message verbatim, and
/// flagging that would punish accurate reporting. URLs and file paths are
/// dropped as tokens by [`scan_tokens`] rather than here, since they can appear
/// mid-sentence.
pub fn prose_without_artifacts(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_fence = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let mut in_backtick = false;
        let mut in_quote = false;
        for c in line.chars() {
            match c {
                '`' => {
                    if !in_quote {
                        in_backtick = !in_backtick;
                    }
                }
                '"' | '\u{201C}' | '\u{201D}' | '\u{00AB}' | '\u{00BB}' | '\u{300C}'
                | '\u{300D}' => {
                    if !in_backtick {
                        in_quote = !in_quote;
                    }
                }
                _ => {
                    if !in_backtick && !in_quote {
                        out.push(c);
                    }
                }
            }
        }
        out.push('\n');
    }
    out
}

/// Split prose into candidate tokens, dropping ones that are structural rather
/// than linguistic.
///
/// A path, URL, email, flag or code identifier is not prose: it may legitimately
/// carry characters from any script, and it is exactly the kind of token that
/// appears in an otherwise clean sentence. Dropping them keeps the check honest.
fn scan_tokens(prose: &str) -> Vec<String> {
    prose
        .split_whitespace()
        .map(|raw| raw.trim_matches(|c: char| !c.is_alphanumeric() && script_of(c).is_none()))
        .filter(|token| !token.is_empty())
        .filter(|token| !is_structural(token))
        .map(str::to_string)
        .collect()
}

/// Whether a token is a URL, path, flag, identifier or address rather than a word.
fn is_structural(token: &str) -> bool {
    token.contains("://")
        || token.contains('\\')
        || token.contains('@')
        || token.contains('=')
        || token.contains('_')
        || token.contains("::")
        || token.starts_with('/')
        || token.starts_with("./")
        || token.starts_with("~/")
        || token.starts_with('-')
        || token.starts_with('$')
        // `C:` style drive prefixes and `foo.rs:12` citations.
        || token
            .split(':')
            .next()
            .is_some_and(|head| head.len() == 1 && head.chars().all(|c| c.is_ascii_alphabetic()))
        || token.ends_with(".rs")
        || token.ends_with(".md")
        || token.ends_with(".json")
        || token.ends_with(".toml")
        || token.ends_with(".py")
        || token.ends_with(".sh")
        || token.ends_with(".js")
        || token.ends_with(".ts")
}

/// Tokens in `text` written in a script the declared language does not use.
///
/// Only the artifacts-free prose is scanned, only at most `limit` violations are
/// returned (the first ones, in reading order), and Latin is never a violation.
/// An empty result means "no script drift detected", not "the language is
/// correct": unknown scripts and spelling variants pass this check.
pub fn language_violations(
    text: &str,
    declared: Option<&str>,
    limit: usize,
) -> Vec<LanguageViolation> {
    let declared = declared
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .unwrap_or("en-US");
    let allowed = allowed_scripts(declared);
    let prose = prose_without_artifacts(text);
    let mut violations: Vec<LanguageViolation> = Vec::new();
    for token in scan_tokens(&prose) {
        let mut foreign: Option<Script> = None;
        for c in token.chars() {
            let Some(script) = script_of(c) else {
                continue;
            };
            if !allowed.contains(&script) {
                foreign = Some(script);
                break;
            }
        }
        if let Some(script) = foreign {
            if violations.iter().any(|seen| seen.token == token) {
                continue;
            }
            violations.push(LanguageViolation {
                token,
                script: script.as_str(),
                declared: declared.to_string(),
            });
            if violations.len() >= limit {
                break;
            }
        }
    }
    violations
}

/// Directive pinning the session language, appended to the static system prompt.
///
/// The unpinned half is unconditional — it is the rule that was violated, and it
/// costs two sentences in every session. The pinned half is added only when the
/// operator declared a language, and names it.
pub fn output_language_directive(declared: Option<&str>) -> String {
    let mut directive = String::from(
        "Answer in the language the operator writes in, and keep one language for the whole \
         session: never switch script or language mid-session, and never mix fragments of \
         another script into a deliverable. Quote foreign-language text inside backticks or a \
         code fence when it is source material.",
    );
    if let Some(tag) = declared.map(str::trim).filter(|tag| !tag.is_empty()) {
        directive.push_str(&format!(
            " This session is declared `{tag}`; write all prose in it, including report \
             headings and finding lines."
        ));
    }
    directive
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_fragment_in_an_english_session_is_reported() {
        // The observed failure: an English deliverable carrying Han text.
        let report =
            "## Findings\n\nThe endpoint rejects the token.\n\n\u{4f60}\u{597d}\u{4e16}\u{754c}\n";
        let violations = language_violations(report, Some("en-US"), 5);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert_eq!(violations[0].script, "han");
        assert_eq!(violations[0].declared, "en-US");
    }

    #[test]
    fn quoted_artifacts_and_code_are_exempt() {
        // A report may quote a foreign error string verbatim, or show payloads.
        // The quote is what makes it source material rather than prose.
        let report = "## Blocked / negative results\n\nThe server answered \u{201c}\u{4e0d}\u{5141}\u{8bb8}\u{201d} for the probe.\n\n```\n\u{4f60}\u{597d}\n```\n\nUse `\u{30c6}\u{30b9}\u{30c8}` as the marker.\n";
        assert!(language_violations(report, Some("en-US"), 5).is_empty());
    }

    #[test]
    fn the_same_foreign_text_unquoted_is_a_violation() {
        // The exemption is for quoting, not for foreign text in general: the
        // identical token outside the quotes must still be reported, or the check
        // could be silenced by removing a quotation mark.
        let quoted = "The server said \u{201c}\u{4e0d}\u{5141}\u{8bb8}\u{201d}.\n";
        let bare = "The server said \u{4e0d}\u{5141}\u{8bb8}.\n";
        assert!(language_violations(quoted, Some("en-US"), 5).is_empty());
        assert_eq!(language_violations(bare, Some("en-US"), 5).len(), 1);
    }

    #[test]
    fn urls_paths_and_identifiers_are_not_prose() {
        let report = "See https://example.test/\u{4e2d}\u{6587} and src/\u{65e5}\u{672c}/mod.rs and flag_--\u{4e2d}\u{6587}.\n";
        assert!(language_violations(report, Some("en-US"), 5).is_empty());
    }

    #[test]
    fn latin_is_allowed_in_every_declared_language() {
        let report = "The `settings` object uses ISO-8601 timestamps and UTF-8.\n";
        for declared in ["en-US", "zh-CN", "ru-RU", "ja-JP", "el-GR", "ar-EG"] {
            assert!(
                language_violations(report, Some(declared), 5).is_empty(),
                "{declared}"
            );
        }
    }

    #[test]
    fn a_declared_session_accepts_its_own_script_and_still_flags_others() {
        // A Chinese session is not a violation of itself, but Cyrillic drifting
        // into it is, which is the same rule applied symmetrically.
        let report =
            "\u{4f60}\u{597d}\u{4e16}\u{754c} \u{041f}\u{0440}\u{0438}\u{0432}\u{0435}\u{0442}\n";
        let violations = language_violations(report, Some("zh-CN"), 5);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert_eq!(violations[0].script, "cyrillic");
    }

    #[test]
    fn japanese_allows_kana_and_han_but_korean_hangul_is_foreign() {
        let japanese = "\u{30c6}\u{30b9}\u{30c8}\u{4e2d}\u{6587}\n";
        assert!(language_violations(japanese, Some("ja-JP"), 5).is_empty());
        let mixed = "\u{30c6}\u{30b9}\u{30c8} \u{d55c}\u{ad6d}\u{c5b4}\n";
        let violations = language_violations(mixed, Some("ja-JP"), 5);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert_eq!(violations[0].script, "hangul");
    }

    #[test]
    fn an_unset_declaration_defaults_to_the_shipped_american_english_contract() {
        let report = "\u{4e2d}\u{6587}\n";
        assert_eq!(language_violations(report, None, 5).len(), 1);
        // "auto" is the operator saying "follow me"; it is not a declared tag.
        assert_eq!(language_violations(report, Some("auto"), 5).len(), 1);
    }

    #[test]
    fn violation_reporting_is_bounded_and_deduplicated() {
        let report = "\u{4e2d}\u{6587} \u{4e2d}\u{6587} \u{65e5}\u{672c} \u{d55c}\u{ad6d} \u{041f}\u{0440}\u{0438}\n";
        let violations = language_violations(report, Some("en-US"), 2);
        assert_eq!(violations.len(), 2, "{violations:?}");
        assert_eq!(violations[0].token, "\u{4e2d}\u{6587}");
        assert_eq!(violations[1].token, "\u{65e5}\u{672c}");
    }

    #[test]
    fn dominant_script_needs_more_than_a_stray_glyph() {
        assert_eq!(
            dominant_non_latin_script("mostly english \u{4e2d}", 2),
            None
        );
        assert_eq!(
            dominant_non_latin_script("\u{4e2d}\u{6587}\u{6d4b}\u{8bd5}", 2),
            Some(Script::Han)
        );
        assert_eq!(dominant_non_latin_script("plain english", 2), None);
    }

    #[test]
    fn primary_subtag_normalizes_case_and_region() {
        assert_eq!(primary_subtag("en-US"), "en");
        assert_eq!(primary_subtag("ZH_cn"), "zh");
        assert_eq!(primary_subtag("  ja  "), "ja");
        assert_eq!(primary_subtag(""), "");
    }

    #[test]
    fn unknown_scripts_are_never_accused() {
        // Armenian is outside the tracked set, so it yields no violation rather
        // than a false one.
        let report = "\u{0540}\u{0561}\u{0575}\u{0565}\u{0580}\u{0565}\u{0576}\n";
        assert!(language_violations(report, Some("en-US"), 5).is_empty());
    }

    #[test]
    fn directive_names_the_declared_language_only_when_set() {
        let unpinned = output_language_directive(None);
        assert!(unpinned.contains("keep one language for the whole session"));
        assert!(!unpinned.contains("declared"));
        let pinned = output_language_directive(Some("fr-FR"));
        assert!(pinned.contains("`fr-FR`"), "{pinned}");
    }
}
