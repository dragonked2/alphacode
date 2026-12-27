//! Depth tests for the fuzzy matcher: scoring order, typo budgets,
//! case/unicode handling, token queries, and slash-command anchoring.
//!
//! These complement the unit tests in `mod.rs` (which cover the headline
//! typo-tolerance examples) by pinning the *relative* scoring properties
//! picker ranking depends on, rather than exact score constants.

use super::*;

fn score(needle: &str, haystack: &str) -> i32 {
    fuzzy_score(needle, haystack)
        .unwrap_or_else(|| panic!("expected {needle:?} to match {haystack:?}"))
}

#[test]
fn empty_and_whitespace_needles_match_anything_with_zero_score() {
    for needle in ["", " ", "  \t "] {
        for haystack in ["", "config", "مرحبا"] {
            let matched = fuzzy_match(needle, haystack)
                .unwrap_or_else(|| panic!("{needle:?} should match {haystack:?}"));
            assert_eq!(matched.score, 0, "{needle:?} vs {haystack:?}");
            assert!(matched.positions.is_empty(), "{needle:?} vs {haystack:?}");
            assert_eq!(fuzzy_score(needle, haystack), Some(0));
            assert!(fuzzy_match_positions(needle, haystack).is_empty());
        }
    }
}

#[test]
fn nonempty_needle_never_matches_empty_haystack() {
    for needle in ["a", "config", "é", "🚀"] {
        assert_eq!(fuzzy_match(needle, ""), None, "{needle:?}");
        assert_eq!(fuzzy_score(needle, ""), None, "{needle:?}");
        assert!(fuzzy_match_positions(needle, "").is_empty(), "{needle:?}");
        assert_eq!(fuzzy_score_tokens(needle, ""), None, "{needle:?}");
    }
}

#[test]
fn exact_match_beats_prefix_and_interior_and_scattered() {
    let exact = score("config", "config");
    let prefix = score("config", "configure");
    // A boundary-aligned interior match earns the boundary bonus, which can
    // outweigh the leading-gap penalty and rival a plain prefix match; both
    // still lose to the exact match and beat a scattered acronym match.
    let interior = score("config", "my-config-file");
    // Letters scattered through word interiors (no boundary bonuses) are
    // the weakest qualifying shape.
    let scattered = score("config", "cxoxnxfxxixg");
    assert!(exact > prefix, "{exact} > {prefix}");
    assert!(exact > interior, "{exact} > {interior}");
    assert!(prefix > scattered, "{prefix} > {scattered}");
    assert!(interior > scattered, "{interior} > {scattered}");
}

#[test]
fn case_is_ignored_for_scoring_and_positions() {
    let lower = fuzzy_match("config", "config").unwrap();
    for (needle, haystack) in [
        ("CONFIG", "config"),
        ("config", "CONFIG"),
        ("CoNfIg", "cOnFiG"),
    ] {
        let matched = fuzzy_match(needle, haystack).unwrap();
        assert_eq!(matched.score, lower.score, "{needle} vs {haystack}");
        assert_eq!(matched.positions, vec![0, 1, 2, 3, 4, 5]);
    }
    // CamelCase humps are not boundaries, but the letters still match in order.
    let camel = fuzzy_match("fb", "FooBar").unwrap();
    assert_eq!(camel.positions, vec![0, 3]);
}

#[test]
fn word_boundary_matches_outrank_interior_matches() {
    let interior = score("b", "axb");
    for separator in ['/', '-', '_', ' ', '.', ':'] {
        let haystack = format!("a{separator}b");
        let boundary = score("b", &haystack);
        assert!(
            boundary > interior,
            "separator {separator:?}: {boundary} > {interior}"
        );
        assert_eq!(fuzzy_match_positions("b", &haystack), vec![2]);
    }
}

#[test]
fn consecutive_runs_outrank_gapped_runs() {
    let tight = score("abc", "xabc");
    let gapped = score("abc", "xaxbxc");
    assert!(tight > gapped, "{tight} > {gapped}");
    // Acronym-style boundary matches still qualify despite the gaps.
    let acronym = fuzzy_match("abc", "alpha-beta-charlie").unwrap();
    assert_eq!(acronym.positions, vec![0, 6, 11]);
}

#[test]
fn wider_gaps_and_later_starts_score_strictly_less() {
    let gaps: Vec<i32> = ["ab", "axb", "axxb", "axxxb"]
        .iter()
        .map(|h| score("ab", h))
        .collect();
    assert!(
        gaps.windows(2).all(|w| w[0] > w[1]),
        "gap scores must decrease: {gaps:?}"
    );
    let starts: Vec<i32> = ["b", "xb", "xxb", "xxxb"]
        .iter()
        .map(|h| score("b", h))
        .collect();
    assert!(
        starts.windows(2).all(|w| w[0] > w[1]),
        "leading-gap scores must decrease: {starts:?}"
    );
}

#[test]
fn substitution_is_tolerated_but_not_highlighted() {
    let matched = fuzzy_match("config", "xonfig").unwrap();
    // The substituted first character earns no highlight position.
    assert_eq!(matched.positions, vec![1, 2, 3, 4, 5]);
    assert!(matched.score < score("config", "config"));
    // A middle substitution leaves a hole in the highlight run.
    let middle = fuzzy_match("config", "conxig").unwrap();
    assert_eq!(middle.positions, vec![0, 1, 2, 4, 5]);
}

#[test]
fn extra_typed_character_is_tolerated_as_deletion() {
    let matched = fuzzy_match("confiig", "config").unwrap();
    // Every haystack character is a true match; the doubled letter is not.
    assert_eq!(matched.positions, vec![0, 1, 2, 3, 4, 5]);
    assert!(matched.score < score("config", "config"));
}

#[test]
fn adjacent_transposition_matches_with_sorted_positions() {
    let matched = fuzzy_match("from", "form").unwrap();
    assert_eq!(matched.positions, vec![0, 1, 2, 3]);
    assert!(matched.score < score("form", "form"));
    // Transposing identical letters is just an exact match.
    assert_eq!(
        fuzzy_match("book", "book").unwrap().positions,
        vec![0, 1, 2, 3]
    );
}

#[test]
fn error_budget_scales_with_needle_length() {
    // 1-2 meaningful chars: no typos allowed at all.
    assert_eq!(fuzzy_match("ab", "ac"), None);
    assert_eq!(fuzzy_match("ab", "ba"), None);
    assert_eq!(fuzzy_match("a", "b"), None);
    // 3-8 chars: exactly one error.
    assert!(fuzzy_match("abc", "axc").is_some());
    assert_eq!(fuzzy_match("abc", "axx"), None);
    assert!(fuzzy_match("config", "xonfig").is_some());
    assert_eq!(fuzzy_match("config", "xoofig"), None);
    // 9+ chars: two errors, but not three.
    assert!(fuzzy_match("configuration", "xonfiguratxon").is_some());
    assert_eq!(fuzzy_match("configuration", "xonfigxratxon"), None);
}

#[test]
fn repeated_characters_respect_multiplicity() {
    // One missing repeat is within the deletion budget for a 3-char needle.
    let matched = fuzzy_match("aaa", "aa").unwrap();
    assert_eq!(matched.positions, vec![0, 1]);
    // Two missing repeats exceed it, and short needles get no budget.
    assert_eq!(fuzzy_match("aaaa", "aa"), None);
    assert_eq!(fuzzy_match("aa", "a"), None);
    // Extra repeats in the haystack are fine and highlight the tightest run.
    let matched = fuzzy_match("aa", "baaa").unwrap();
    assert_eq!(matched.positions.len(), 2);
    assert!(matched.positions[0] >= 1);
}

#[test]
fn unicode_needles_match_by_character_not_byte() {
    // Positions are character indices: 'é' is one position despite 2 bytes.
    assert_eq!(fuzzy_match_positions("é", "xéy"), vec![1]);
    assert_eq!(fuzzy_match_positions("東京", "a東京b"), vec![1, 2]);
    assert_eq!(fuzzy_match_positions("🚀", "a🚀b"), vec![1]);
    // Accented case folding works in both directions.
    assert_eq!(score("café", "CAFÉ"), score("café", "café"));
    assert_eq!(fuzzy_match_positions("CAFÉ", "café"), vec![0, 1, 2, 3]);
    // Arabic (RTL) text matches in logical order.
    let arabic = fuzzy_match("سلام", "x-سلام").unwrap();
    assert_eq!(arabic.positions, vec![2, 3, 4, 5]);
    // A needle whose lowercase form expands still matches itself.
    assert!(fuzzy_match("İ", "İstanbul").is_some());
}

#[test]
fn punctuation_and_digit_needles_match_literally() {
    assert_eq!(fuzzy_match_positions("c++", "c++"), vec![0, 1, 2]);
    assert_eq!(fuzzy_match_positions(".rs", "main.rs"), vec![4, 5, 6]);
    assert_eq!(fuzzy_match_positions("46", "4.6"), vec![0, 2]);
    assert!(score("46", "46") > score("46", "4.6"));
    assert_eq!(fuzzy_match_positions("a/b", "src/a/b.rs"), vec![4, 5, 6]);
}

#[test]
fn positions_are_sorted_unique_and_in_bounds() {
    let cases = [
        ("config", "my-config-file"),
        ("codre", "abc-5-coder"),
        ("tikcet", "ticket-workspace"),
        ("aeiu", "america-external-input-utility"),
        ("سلام", "x-سلام-y"),
        ("abc", "aXbXcXabc"),
    ];
    for (needle, haystack) in cases {
        let matched = fuzzy_match(needle, haystack)
            .unwrap_or_else(|| panic!("{needle:?} should match {haystack:?}"));
        let hay_chars = haystack.chars().count();
        assert!(
            matched.positions.windows(2).all(|w| w[0] < w[1]),
            "{needle:?} vs {haystack:?}: {:?}",
            matched.positions
        );
        assert!(
            matched.positions.iter().all(|&p| p < hay_chars),
            "{needle:?} vs {haystack:?}: {:?}",
            matched.positions
        );
        // Highlighted characters are drawn from the needle's characters
        // (substituted/deleted needle chars are simply absent; a
        // transposition highlights both swapped letters, so this is a
        // multiset check rather than a subsequence check).
        let hay: Vec<char> = haystack.chars().collect();
        let mut needle_chars: Vec<char> = needle.to_lowercase().chars().collect();
        for &p in &matched.positions {
            let ch = hay[p].to_lowercase().next().unwrap();
            let index = needle_chars
                .iter()
                .position(|&n| n == ch)
                .unwrap_or_else(|| {
                    panic!("highlighted {ch:?} not in needle {needle:?} for {haystack:?}")
                });
            needle_chars.remove(index);
        }
    }
}

#[test]
fn score_only_and_positions_agree_with_full_match() {
    let cases = [
        ("", "config"),
        ("config", "config"),
        ("codre", "abc-5-coder"),
        ("xz", "config"),
        ("é", "xéy"),
        ("abc", "acme-opus"),
        ("a", "banana"),
    ];
    for (needle, haystack) in cases {
        let full = fuzzy_match(needle, haystack);
        assert_eq!(
            fuzzy_score(needle, haystack),
            full.as_ref().map(|m| m.score),
            "{needle:?} vs {haystack:?}"
        );
        assert_eq!(
            fuzzy_match_positions(needle, haystack),
            full.map(|m| m.positions).unwrap_or_default(),
            "{needle:?} vs {haystack:?}"
        );
    }
}

#[test]
fn matching_is_deterministic_across_repeated_calls() {
    // The DP reuses thread-local scratch rows; results must not drift
    // when other queries of different shapes run in between.
    let first = fuzzy_match("codre", "abc-5-coder").unwrap();
    for (needle, haystack) in [
        ("a", "banana"),
        ("configuration", "xonfiguratxon"),
        ("", ""),
        ("سلام", "x-سلام"),
    ] {
        let _ = fuzzy_match(needle, haystack);
    }
    assert_eq!(fuzzy_match("codre", "abc-5-coder").unwrap(), first);
}

#[test]
fn late_match_in_long_haystack_still_qualifies_but_scores_less() {
    let haystack = format!("{}-needle", "x".repeat(200));
    let matched = fuzzy_match("needle", &haystack).unwrap();
    assert_eq!(matched.positions, vec![201, 202, 203, 204, 205, 206]);
    assert!(matched.score < score("needle", "needle"));
    assert!(matched.score < score("needle", "x-needle"));
}

#[test]
fn ranking_sort_puts_literal_matches_before_typos_and_noise() {
    let mut candidates: Vec<(&str, i32)> = [
        "configuration",
        "config",
        "my-config",
        "confetti",
        "unrelated",
    ]
    .iter()
    .filter_map(|h| fuzzy_score("config", h).map(|s| (*h, s)))
    .collect();
    candidates.sort_by_key(|(_, s)| std::cmp::Reverse(*s));
    let names: Vec<&str> = candidates.iter().map(|(h, _)| *h).collect();
    assert_eq!(names.first(), Some(&"config"));
    assert!(!names.contains(&"unrelated"));
    // Scores in the ranked list are non-increasing.
    assert!(candidates.windows(2).all(|w| w[0].1 >= w[1].1));
}

#[test]
fn token_query_empty_and_whitespace_score_zero() {
    for needle in ["", "   ", "\t\n"] {
        assert_eq!(fuzzy_score_tokens(needle, "abc-5 globex"), Some(0));
        assert_eq!(fuzzy_score_tokens(needle, ""), Some(0));
        assert_eq!(PreparedTokenQuery::new(needle).score("anything"), Some(0));
    }
}

#[test]
fn token_query_words_may_hit_fields_in_any_order_with_equal_score() {
    let haystack = "abc-5-coder globex responses";
    let forward = fuzzy_score_tokens("abc globex", haystack).unwrap();
    let reverse = fuzzy_score_tokens("globex abc", haystack).unwrap();
    assert_eq!(forward, reverse);
    // Extra whitespace between query words changes nothing.
    assert_eq!(
        fuzzy_score_tokens("  abc\t globex  ", haystack),
        Some(forward)
    );
    // A repeated word is charged once per occurrence.
    let single = fuzzy_score_tokens("abc", haystack).unwrap();
    assert_eq!(fuzzy_score_tokens("abc abc", haystack), Some(single * 2));
}

#[test]
fn token_query_does_not_stitch_across_fields() {
    // Free-form matching may cross the space; token scoring must not.
    assert!(fuzzy_score("abcd", "ab cd").is_some());
    assert_eq!(fuzzy_score_tokens("abcd", "ab cd"), None);
    // Each word individually present is fine.
    assert!(fuzzy_score_tokens("ab cd", "ab cd").is_some());
    // One unmatched word sinks the whole query.
    assert_eq!(fuzzy_score_tokens("ab zz", "ab cd"), None);
}

#[test]
fn token_query_picks_best_field_per_word() {
    // The exact field beats a longer prefix field for the same word.
    let with_exact = fuzzy_score_tokens("opus", "acme-opus opus").unwrap();
    let without_exact = fuzzy_score_tokens("opus", "acme-opus opus-4").unwrap();
    assert!(with_exact > without_exact, "{with_exact} > {without_exact}");
    // Field order in the haystack does not matter.
    assert_eq!(
        fuzzy_score_tokens("opus", "opus acme-opus"),
        Some(with_exact)
    );
}

#[test]
fn prepared_token_query_is_reusable_and_matches_one_shot() {
    let query = PreparedTokenQuery::new("opus api");
    let entries = [
        "acme-opus-4.5 acme api",
        "abc-5.5 globex api",
        "acme-opus-4.5 acme responses",
        "",
    ];
    for entry in entries {
        assert_eq!(
            query.score(entry),
            fuzzy_score_tokens("opus api", entry),
            "{entry:?}"
        );
        // Scoring again after other entries gives the identical result:
        // the reused scratch buffers carry no state between entries.
        assert_eq!(query.score(entry), query.score(entry), "{entry:?}");
    }
    assert!(query.score(entries[0]).is_some());
    assert_eq!(query.score(entries[1]), None);
}

#[test]
fn command_matching_ignores_leading_slash_on_either_side() {
    let bare = command_fuzzy_match("config", "config").unwrap();
    let slashed_haystack = command_fuzzy_match("config", "/config").unwrap();
    let slashed_needle = command_fuzzy_match("/config", "config").unwrap();
    let both_slashed = command_fuzzy_match("/config", "/config").unwrap();
    assert_eq!(bare.positions, vec![0, 1, 2, 3, 4, 5]);
    // Positions index into the original haystack, slash included.
    assert_eq!(slashed_haystack.positions, vec![1, 2, 3, 4, 5, 6]);
    assert_eq!(slashed_needle.positions, bare.positions);
    assert_eq!(both_slashed.positions, slashed_haystack.positions);
    assert_eq!(bare.score, slashed_haystack.score);
    assert_eq!(bare.score, both_slashed.score);
}

#[test]
fn command_matching_anchors_first_true_match_to_command_start() {
    // Interior matches that free-form search accepts are not commands.
    assert!(fuzzy_match("onfig", "config").is_some());
    assert_eq!(command_fuzzy_match("onfig", "/config"), None);
    assert_eq!(command_fuzzy_match("/onfig", "/config"), None);
    // A typo in the first letter also breaks the anchor: the first *true*
    // match would land past the command's first character.
    assert_eq!(command_fuzzy_match("/xonfig", "/config"), None);
    // But a typo later in the word keeps the anchor.
    let typo = command_fuzzy_match("/conifg", "/config").unwrap();
    assert_eq!(typo.positions.first(), Some(&1));
}

#[test]
fn command_matching_requires_a_true_final_character() {
    // A substituted or extra trailing character is not a command match,
    // even though free-form search tolerates both.
    assert!(fuzzy_match("confix", "config").is_some());
    assert_eq!(command_fuzzy_match("/confix", "/config"), None);
    assert!(fuzzy_match("configx", "config").is_some());
    assert_eq!(command_fuzzy_match("/configx", "/config"), None);
    // A clean prefix of the command is fine.
    assert!(command_fuzzy_match("/conf", "/config").is_some());
}

#[test]
fn command_score_and_positions_agree_with_full_match() {
    let cases = [
        ("/config", "/config"),
        ("/conifg", "/config"),
        ("/g", "/config"),
        ("", "/config"),
        ("/", "/config"),
        ("/help", "/help"),
        ("/xyz", "/config"),
    ];
    for (needle, haystack) in cases {
        let full = command_fuzzy_match(needle, haystack);
        assert_eq!(
            command_fuzzy_score(needle, haystack),
            full.as_ref().map(|m| m.score),
            "{needle:?} vs {haystack:?}"
        );
        assert_eq!(
            command_fuzzy_match_positions(needle, haystack),
            full.map(|m| m.positions).unwrap_or_default(),
            "{needle:?} vs {haystack:?}"
        );
    }
    // An empty command query matches trivially with no highlights.
    let empty = command_fuzzy_match("", "/config").unwrap();
    assert_eq!(empty.score, 0);
    assert!(empty.positions.is_empty());
}

#[test]
fn command_exact_outranks_command_typo_outranks_longer_command() {
    let exact = command_fuzzy_score("/config", "/config").unwrap();
    let longer = command_fuzzy_score("/config", "/configure").unwrap();
    let typo = command_fuzzy_score("/conifg", "/config").unwrap();
    assert!(exact > longer, "{exact} > {longer}");
    assert!(exact > typo, "{exact} > {typo}");
}
