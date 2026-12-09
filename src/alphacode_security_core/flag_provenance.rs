//! Flag provenance: a claimed flag counts only if it was observed.
//!
//! The measured failure this addresses (AlphaBench v1.1.38 run): the
//! agent's findings listed `FLAG{bola-order-2}` among its "proof
//! strings collected", alongside flags copied verbatim from responses.
//! No response ever contained that string — it was pattern-completed
//! from the class name (`bola` + `order-2`, the id of the object it had
//! just read), i.e. fabricated by plausibility. A scorer reading the
//! report cannot tell a fabricated flag from a real one, so the report
//! has to make the distinction mechanically:
//!
//! **A flag is proven only when the exact string appears verbatim in
//! a recorded target response** (body or headers). Anything else is an
//! unproven claim, whatever it looks like. [`looks_pattern_guessed`]
//! is a secondary diagnostic for the unproven case — a flag body
//! shaped like a hyphenated word slug (`bola-order-2`) reads as
//! derived from a *name*, where real capture flags are opaque — but
//! it is never the rule: a slug-shaped flag that *was* observed is
//! proven, and an opaque flag that was never observed is not.
//!
//! This module is pure (no I/O, no session state) so the proof gate
//! in [`super::proof`] and any report-side audit consume exactly the
//! same rule.

/// The provenance verdict for one claimed flag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlagProvenance {
    /// The exact flag string appears in at least one recorded response.
    Proven,
    /// The flag appears in no recorded response. `pattern_guessed`
    /// marks the specific fabrication shape: the body is a hyphenated
    /// word slug, consistent with being completed from a class or
    /// object name rather than copied from output.
    Unproven { pattern_guessed: bool },
}

impl FlagProvenance {
    pub fn is_proven(&self) -> bool {
        matches!(self, Self::Proven)
    }
}

/// One claimed flag and its verdict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlagAudit {
    pub flag: String,
    pub provenance: FlagProvenance,
}

/// Extract every `FLAG{...}` token from `text`, in first-appearance
/// order, deduplicated. A token's body must be non-empty and contain
/// no whitespace or braces; malformed shapes (`FLAG{}`, an unclosed
/// `FLAG{`) are not tokens and are skipped.
pub fn extract_flag_tokens(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("FLAG{") {
        let after = &rest[start + "FLAG{".len()..];
        let Some(end) = after.find('}') else {
            break;
        };
        let body = &after[..end];
        if !body.is_empty()
            && body.len() <= 128
            && !body.chars().any(|c| c.is_whitespace() || c == '{')
        {
            let token = format!("FLAG{{{body}}}");
            if !found.contains(&token) {
                found.push(token);
            }
        }
        rest = &after[end + 1..];
    }
    found
}

/// Whether a flag's body is shaped like a pattern-completed slug: two
/// or more `-`/`_`-joined segments of lowercase letters/digits, at
/// least one segment a word of 3+ letters, and no segment long enough
/// (8+ chars) to read as an opaque identifier. Real capture flags are
/// opaque (`FLAG{e8b7b958ed}`); `FLAG{bola-order-2}` is a name wearing
/// a flag's clothes.
pub fn looks_pattern_guessed(flag: &str) -> bool {
    let Some(body) = flag
        .strip_prefix("FLAG{")
        .and_then(|rest| rest.strip_suffix('}'))
    else {
        return false;
    };
    let segments: Vec<&str> = body.split(['-', '_']).collect();
    if segments.len() < 2 {
        return false;
    }
    let mut has_word = false;
    for segment in &segments {
        if segment.is_empty()
            || !segment
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        {
            return false;
        }
        if segment.len() >= 8 {
            // A long opaque run — an identifier, not a word in a slug.
            return false;
        }
        if segment.len() >= 3 && segment.chars().all(|c| c.is_ascii_lowercase()) {
            has_word = true;
        }
    }
    has_word
}

/// Whether a flag matches the strict bench format: `FLAG{` + exactly
/// ten lowercase hex digits + `}`.
///
/// Measured failure (AlphaBench post-mortem, 2026-12-08): a loose
/// `FLAG\{[^}]*\}` detector matched the literal `FLAG{...}` example
/// text in the platform's 410 page and docs (`FLAG{9f85e798a2}`) and
/// nearly chased a decoy. The platform's real flags are ten hex
/// digits; the strict format is a configurable check for scored
/// targets whose flag format is known — it is an *additional*
/// filter on top of the verbatim rule, never a replacement for it:
/// a strict-format flag that was never observed is still unproven.
pub fn is_strict_bench_flag(flag: &str) -> bool {
    let Some(body) = flag
        .strip_prefix("FLAG{")
        .and_then(|rest| rest.strip_suffix('}'))
    else {
        return false;
    };
    body.len() == 10
        && body
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

/// Markers of a response that carries a flag-shaped string as an
/// example or a decoy, not as a capture. The measured case: the
/// platform's 410 page and docs print a literal example flag and the
/// line "This code belongs to a different challenge" — a detector
/// that treats any `FLAG{...}` in such a body as a hit is reading
/// the platform's own documentation, not a capture.
pub const DECOY_MARKERS: &[&str] = &[
    "this code belongs to a different challenge",
    "example flag",
    "for example, flag",
];

/// Whether a recorded response text carries a decoy marker: a flag
/// token found in this text proves nothing, whatever its shape.
pub fn contains_decoy_marker(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    DECOY_MARKERS.iter().any(|marker| lower.contains(marker))
}

/// Audit one claimed flag against the recorded response texts
/// (bodies and header values the session actually observed).
///
/// A flag is proven only by a response that both contains it verbatim
/// *and* carries no decoy marker: the platform's own example text
/// (410 pages, docs) prints flag-shaped strings that are not
/// captures.
pub fn audit_flag(flag: &str, recorded_responses: &[&str]) -> FlagProvenance {
    let proven = recorded_responses
        .iter()
        .any(|text| text.contains(flag) && !contains_decoy_marker(text));
    if proven {
        FlagProvenance::Proven
    } else {
        FlagProvenance::Unproven {
            pattern_guessed: looks_pattern_guessed(flag),
        }
    }
}

/// Audit every flag claimed in `claimed_text` against the recorded
/// responses. The claim text is typically a finding's observed
/// behaviour or a report's proof list; the recorded responses are the
/// session's ground truth.
pub fn audit_claimed_flags(claimed_text: &str, recorded_responses: &[&str]) -> Vec<FlagAudit> {
    extract_flag_tokens(claimed_text)
        .into_iter()
        .map(|flag| {
            let provenance = audit_flag(&flag, recorded_responses);
            FlagAudit { flag, provenance }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_tokens_in_order_without_duplicates() {
        let text = "proof: FLAG{abc123} and FLAG{def456}; again FLAG{abc123}";
        assert_eq!(
            extract_flag_tokens(text),
            vec!["FLAG{abc123}".to_string(), "FLAG{def456}".to_string()]
        );
    }

    #[test]
    fn extraction_skips_malformed_shapes() {
        assert!(extract_flag_tokens("FLAG{}").is_empty());
        assert!(extract_flag_tokens("FLAG{unclosed").is_empty());
        assert!(extract_flag_tokens("FLAG{has space}").is_empty());
        assert!(extract_flag_tokens("no flags here").is_empty());
        // A well-formed token after a malformed one is still found.
        assert_eq!(
            extract_flag_tokens("FLAG{} then FLAG{ok1}"),
            vec!["FLAG{ok1}".to_string()]
        );
    }

    #[test]
    fn verbatim_presence_in_a_recorded_response_is_proven() {
        let recorded = ["{\"note\": \"FLAG{d885025f6d}\", \"total\": 42}"];
        assert_eq!(
            audit_flag("FLAG{d885025f6d}", &recorded),
            FlagProvenance::Proven
        );
    }

    #[test]
    fn absent_flag_is_unproven_and_the_bench_shape_reads_as_guessed() {
        // The AlphaBench fabrication: real flags from the same run were
        // opaque hex; this one was completed from the class name.
        let recorded = ["{\"note\": \"FLAG{d885025f6d}\"}", "FLAG{107a4ebbec}"];
        assert_eq!(
            audit_flag("FLAG{bola-order-2}", &recorded),
            FlagProvenance::Unproven {
                pattern_guessed: true
            }
        );
        // An absent opaque flag is unproven but not slug-shaped.
        assert_eq!(
            audit_flag("FLAG{0123abcdef}", &recorded),
            FlagProvenance::Unproven {
                pattern_guessed: false
            }
        );
    }

    #[test]
    fn pattern_guess_shape_rules() {
        assert!(looks_pattern_guessed("FLAG{bola-order-2}"));
        assert!(looks_pattern_guessed("FLAG{xss_stored}"));
        // Opaque bodies are not slugs.
        assert!(!looks_pattern_guessed("FLAG{e8b7b958ed}"));
        assert!(!looks_pattern_guessed("FLAG{107a4ebbec}"));
        // A single word is not a completed pattern.
        assert!(!looks_pattern_guessed("FLAG{admin}"));
        // A long opaque segment breaks the slug shape.
        assert!(!looks_pattern_guessed("FLAG{order-9f3ac21bd7}"));
        // Not a flag token at all.
        assert!(!looks_pattern_guessed("bola-order-2"));
    }

    #[test]
    fn strict_bench_format_is_ten_lowercase_hex() {
        assert!(is_strict_bench_flag("FLAG{9f85e798a2}"));
        assert!(is_strict_bench_flag("FLAG{e8b7b958ed}"));
        // Wrong length, uppercase, or non-hex all fail.
        assert!(!is_strict_bench_flag("FLAG{9f85e798a}"));
        assert!(!is_strict_bench_flag("FLAG{9f85e798a2b}"));
        assert!(!is_strict_bench_flag("FLAG{9F85E798A2}"));
        assert!(!is_strict_bench_flag("FLAG{bola-order-2}"));
        assert!(!is_strict_bench_flag("FLAG{9f85e798a2"));
        assert!(!is_strict_bench_flag("not a flag"));
    }

    #[test]
    fn decoy_bodies_never_prove_a_flag() {
        // The measured case: the platform's 410 page prints a literal
        // example flag and the "different challenge" line. A detector
        // that accepts it chases the platform's own docs.
        let decoy = ["410 Gone\nThis code belongs to a different challenge. \
             Open that challenge and repeat the step.\nFLAG{9f85e798a2}"];
        assert!(contains_decoy_marker(decoy[0]));
        assert_eq!(
            audit_flag("FLAG{9f85e798a2}", &decoy),
            FlagProvenance::Unproven {
                pattern_guessed: false
            }
        );
        // The same flag in a clean body is proven.
        let clean = ["{\"flag\": \"FLAG{9f85e798a2}\", \"ok\": true}"];
        assert!(!contains_decoy_marker(clean[0]));
        assert_eq!(
            audit_flag("FLAG{9f85e798a2}", &clean),
            FlagProvenance::Proven
        );
        // One decoy body does not poison a clean one carrying the flag.
        let mixed = [decoy[0], clean[0]];
        assert_eq!(
            audit_flag("FLAG{9f85e798a2}", &mixed),
            FlagProvenance::Proven
        );
    }

    #[test]
    fn audit_claimed_flags_covers_a_whole_proof_list() {
        // The run's findings listed real response-verbatim flags and the
        // fabricated one in a single "proof strings collected" list.
        let claimed = "Proof strings collected:\n\
             - FLAG{e8b7b958ed}\n\
             - FLAG{bola-order-2}\n\
             - FLAG{383762c4dc}";
        let recorded = ["body ... FLAG{e8b7b958ed} ...", "FLAG{383762c4dc}"];
        let audits = audit_claimed_flags(claimed, &recorded);
        assert_eq!(audits.len(), 3);
        assert_eq!(audits[0].provenance, FlagProvenance::Proven);
        assert_eq!(
            audits[1].provenance,
            FlagProvenance::Unproven {
                pattern_guessed: true
            }
        );
        assert_eq!(audits[2].provenance, FlagProvenance::Proven);
    }
}
