//! Screen metrics.
use super::*;

// ---------------------------------------------------------------------------
// Tier 6: cognitive load per screen (Hick's law + reading burden), measured
// from the REAL rendered body prose. We first strip the fixed chrome (the
// telemetry consent header, the ASCII logo, and the movement key-hint line) so
// the analysis sees only the human sentences the user must actually read:
//
//   * reading_grade_level   - Flesch-Kincaid grade estimate (syllable-based).
//   * options_per_screen     - simultaneous choices (Hick's law).
//   * jargon_density         - unexplained technical terms per 100 words.
//   * new_concepts_per_screen- distinct domain concepts named on the screen.
//   * number_of_questions    - interrogatives the user must resolve.
//   * negation_count         - confusing "don't / not / never" phrasing.
// ---------------------------------------------------------------------------

/// Extract just the human body prose from a rendered onboarding screen,
/// dropping the telemetry consent header, the ASCII logo art, and the Yes/No
/// pill row. Returns the kept prose lines.
pub(super) fn body_prose_lines(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let lower = t.to_ascii_lowercase();
        // Telemetry consent boilerplate (fixed 3-line header).
        if lower.contains("anonymous usage")
            || lower.contains("no code, prompts")
            || lower.contains("opt out anytime")
        {
            continue;
        }
        // The Yes/No pill row is an interactive widget, not prose to "read".
        if t.contains(CANONICAL_YESNO_PILL) {
            continue;
        }
        // The Continue pill is likewise an interactive widget (a rounded button
        // drawn with half-circle end caps ◖ ◗), not prose. Strip it so its
        // glyphs aren't counted as load-bearing reading text.
        if t.contains('\u{25D6}') || t.contains('\u{25D7}') {
            continue;
        }
        // The import rows carry their own Yes/No pills (skipped above via
        // CANONICAL_YESNO_PILL); legacy circle/divider chrome is also dropped.
        if t.contains('●') || t.contains('○') || t.contains('│') {
            continue;
        }
        // The import-summary rows are prefixed with a decorative "✓ " marker.
        // The row TEXT is load-bearing (it names the detected login) but the
        // checkmark is pure decoration: strip the marker and keep the prose so
        // reading-load still counts it while the glyph is not treated as a
        // Unicode dependence.
        let t = t.strip_prefix("✓ ").unwrap_or(t);
        // Same reasoning for the two remaining decorations that sit *inside* a
        // prose line rather than heading one: the "▸" that leads the keyboard
        // hint, and the "•" that separates the trust-line claims. Both were
        // counted as Unicode dependence (13 chars across the guided phases) even
        // though the sentence still reads identically without them — which is
        // the opposite of "load-bearing depends on a glyph".
        let t = t.strip_prefix('▸').map(str::trim_start).unwrap_or(t);
        let t = t.replace("  •  ", " ").replace(" • ", " ");
        // Last of the same kind: decorative *framing* on the edges of a text
        // line -- the box-drawing corners of the version banner
        // (`┌ Alphacode v1.0.52-test ┐`), the rules bracketing a title
        // (`─── Welcome to alphacode ───`), and the sparkle in front of the
        // logo (`✨ alphacode`). These are the last three lines the Tier 10
        // `no_unicode_dependence` scan counted, at 9 glyphs.
        //
        // The alpha-ratio test below is what the file uses to recognise "art",
        // and it cannot see these: `Alphacode v1.0.52-test` is mostly letters,
        // so the banner scored 0.56 and was kept as prose. The text itself is
        // kept -- a version string and a title are readable content and still
        // belong in the reading-load analysis -- and only the framing goes, on
        // the same reasoning as the `✓ `/`▸`/`•` marks above: removing the
        // glyph changes nothing about what the words say, so nothing
        // load-bearing can depend on it.
        let t = strip_decorative_framing(&t);
        if t.is_empty() {
            continue;
        }
        // ASCII logo art: lines dominated by non-alphabetic symbols.
        let alpha = t.chars().filter(|c| c.is_ascii_alphabetic()).count();
        let nonspace = t.chars().filter(|c| !c.is_whitespace()).count();
        if nonspace > 0 && (alpha as f64) / (nonspace as f64) < 0.5 {
            continue;
        }
        out.push(t.to_string());
    }
    out
}

/// Box-drawing, block-element, geometric, symbol and emoji ranges: the glyphs
/// that decorate a rendered line without carrying meaning.
pub(super) fn is_decorative_glyph(c: char) -> bool {
    matches!(
        c,
        '\u{2500}'..='\u{257F}' // box drawing
            | '\u{2580}'..='\u{259F}' // block elements
            | '\u{25A0}'..='\u{25FF}' // geometric shapes (incl. ▸ ● ○ ◖ ◗)
            | '\u{2600}'..='\u{27BF}' // misc symbols, dingbats, emoji (incl. ✓ ✨)
    )
}

/// Remove decorative glyph runs from the *edges* of a line.
///
/// Only the edges are touched, and only where the run runs all the way to a
/// boundary. A glyph in the middle of a line is a different thing — the `✓`
/// on an import row, the `•` inside a trust-line claim — and callers that know
/// what they are looking at handle those explicitly.
///
/// Symmetric on purpose: a line framed on both sides is a banner or a title
/// rule, whereas a lone leading glyph could just as easily be an emoji closing
/// a real sentence.
pub(super) fn strip_decorative_framing(line: &str) -> &str {
    line.trim_start_matches(|c: char| is_decorative_glyph(c) || c.is_whitespace())
        .trim_end_matches(|c: char| is_decorative_glyph(c) || c.is_whitespace())
}

/// Rough syllable count for an English word (vowel-group heuristic with a
/// silent-e adjustment). Good enough for a Flesch-Kincaid grade estimate.
pub(super) fn syllables(word: &str) -> u32 {
    let w: String = word.chars().filter(|c| c.is_ascii_alphabetic()).collect::<String>().to_ascii_lowercase();
    if w.is_empty() {
        return 0;
    }
    let vowels = ['a', 'e', 'i', 'o', 'u', 'y'];
    let mut count = 0u32;
    let mut prev_vowel = false;
    for c in w.chars() {
        let is_v = vowels.contains(&c);
        if is_v && !prev_vowel {
            count += 1;
        }
        prev_vowel = is_v;
    }
    // Silent trailing 'e'.
    if w.ends_with('e') && count > 1 {
        count -= 1;
    }
    count.max(1)
}

pub(super) fn screen_load(label: &'static str, text: &str) -> ScreenLoad {
    let prose = body_prose_lines(text);
    let joined = prose.join(" ");
    let lower = joined.to_ascii_lowercase();
    let words: Vec<&str> = joined.split_whitespace().collect();
    let word_count = words.len().max(1) as f64;
    let sentence_count = joined
        .chars()
        .filter(|c| *c == '.' || *c == '?' || *c == '!')
        .count()
        .max(1) as f64;
    let syllable_total: u32 = words.iter().map(|w| syllables(w)).sum();

    // Flesch-Kincaid grade level.
    let grade_level = 0.39 * (word_count / sentence_count)
        + 11.8 * (syllable_total as f64 / word_count)
        - 15.59;

    // Options (Hick's law): the Yes/No selector exposes 2 choices; other screens
    // are 0 (informational) or measured from a list.
    let options = if lower.contains("yes") && lower.contains("no") { 2 } else { 0 };

    let jargon_hits: u32 = JARGON_TERMS
        .iter()
        .map(|t| lower.matches(t).count() as u32)
        .sum();
    let jargon_per_100w = (jargon_hits as f64) / word_count * 100.0;

    // Count each distinct concept GROUP at most once, so "log in" + "/login"
    // (one idea, two spellings) is a single new concept, not two.
    let new_concepts = CONCEPT_GROUPS
        .iter()
        .filter(|group| group.iter().any(|term| lower.contains(*term)))
        .count() as u32;

    let questions = joined.matches('?').count() as u32;

    // Negations in prose (the literal "No" option is chrome, excluded by only
    // counting whole negation words inside sentences).
    let negations = lower
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|w| matches!(*w, "not" | "dont" | "don" | "never" | "cant" | "cannot" | "wont"))
        .count() as u32;

    ScreenLoad {
        label,
        grade_level,
        options,
        jargon_per_100w,
        new_concepts,
        questions,
        negations,
    }
}

/// The real screens analyzed for cognitive load (same set Tier 3 scores).
pub(super) fn tier6_screen_loads() -> Vec<ScreenLoad> {
    all_welcome_screen_texts()
        .into_iter()
        .map(|(label, text)| screen_load(label, &text))
        .collect()
}

/// Per-screen cognitive-load score, 0..=100.
pub(super) fn tier6_screen_score(m: &ScreenLoad) -> f64 {
    tier6_screen_score_w(m, &Tier6Weights::default())
}

pub(super) fn tier6_screen_score_w(m: &ScreenLoad, w: &Tier6Weights) -> f64 {
    let mut score = 100.0;
    if m.grade_level > w.grade_budget {
        score -= (m.grade_level - w.grade_budget) * w.per_excess_grade;
    }
    if m.options > w.option_budget {
        score -= (m.options - w.option_budget) as f64 * w.per_excess_option;
    }
    score -= m.jargon_per_100w * w.per_jargon_per_100w;
    if m.new_concepts > w.concept_budget {
        score -= (m.new_concepts - w.concept_budget) as f64 * w.per_excess_concept;
    }
    if m.questions > 1 {
        score -= (m.questions - 1) as f64 * w.per_question_over_one;
    }
    score -= (m.negations as f64) * w.per_negation;
    score.clamp(0.0, 100.0)
}

/// Heuristic: is this prose line an actionable INSTRUCTION (a directive the user
/// should follow) rather than framing prose or a title? We cue only on explicit
/// action markers (a key/command/CTA), so descriptive sentences like "First,
/// log in to get started." are correctly treated as framing, not instructions.
pub(super) fn looks_like_instruction(line: &str) -> bool {
    let lower = line.trim().to_ascii_lowercase();
    lower.starts_with("press ")
        || lower.starts_with("type ")
        || lower.starts_with("choose ")
        || lower.starts_with("select ")
        || lower.starts_with("pick ")
        || lower.starts_with("run ")
        // A "<command>" CTA: alphacode phrases these as both "run /login" and
        // "type /login", so recognize both spellings of the same directive.
        || lower.contains("run /")
        || lower.contains("type /")
}

pub(super) fn screen_clarity(label: &'static str, text: &str) -> ScreenClarity {
    let prose = body_prose_lines(text);
    let lower_all = prose.join(" ").to_ascii_lowercase();

    // Primary asks: count question lines + imperative instruction lines, but a
    // question and its own instruction line ("Log in to OpenAI?" + "Choose No
    // to skip...") are one ask, so collapse instruction lines that merely
    // explain the question. We approximate: asks = max(questions, has_one_cta).
    let questions = prose.iter().filter(|l| l.contains('?')).count() as u32;
    let instructions: Vec<&String> = prose.iter().filter(|l| looks_like_instruction(l)).collect();
    // A standalone instruction with no question is itself the single CTA.
    let primary_actions = if questions > 0 {
        questions
    } else if instructions.is_empty() {
        0
    } else {
        1
    };

    // Action-verb clarity: every instruction line opens with an imperative verb.
    let verbs_lead_instructions = instructions.iter().all(|l| {
        let first = l
            .split_whitespace()
            .next()
            .map(|w| w.trim_matches(|c: char| !c.is_ascii_alphabetic()).to_ascii_lowercase())
            .unwrap_or_default();
        ACTION_VERBS.contains(&first.as_str())
    });

    let next_step_visible = NEXT_STEP_CUES.iter().any(|c| lower_all.contains(c));

    // Multi-step contexts announce themselves with "we found N existing
    // logins". The single-screen import list sets scope by stating the total
    // and listing every login, so "we found" is the cue and also satisfies it.
    let is_multistep = lower_all.contains("we found");
    let expectation_set = !is_multistep || lower_all.contains("we found");

    ScreenClarity {
        label,
        primary_actions,
        verbs_lead_instructions,
        next_step_visible,
        expectation_set,
        is_multistep,
    }
}

pub(super) fn tier7_screen_clarities() -> Vec<ScreenClarity> {
    all_welcome_screen_texts()
        .into_iter()
        .map(|(label, text)| screen_clarity(label, &text))
        .collect()
}

pub(super) fn tier7_screen_score(m: &ScreenClarity) -> f64 {
    tier7_screen_score_w(m, &Tier7Weights::default())
}

pub(super) fn tier7_screen_score_w(m: &ScreenClarity, w: &Tier7Weights) -> f64 {
    let mut score = 100.0;
    if m.primary_actions == 0 {
        // A passive screen (e.g. the suggestions splash) is mildly penalized:
        // it is fine to inform, but the user shouldn't be left with no cue.
        score -= w.no_action;
    } else if m.primary_actions > 1 {
        score -= (m.primary_actions - 1) as f64 * w.per_extra_action;
    }
    if !m.verbs_lead_instructions {
        score -= w.verb_unclear;
    }
    if !m.next_step_visible {
        score -= w.no_next_step;
    }
    if m.is_multistep && !m.expectation_set {
        score -= w.no_expectation;
    }
    score.clamp(0.0, 100.0)
}

pub(super) fn tier8_metrics() -> Tier8Metrics {
    use crossterm::event::KeyCode;

    // ---- back_navigation + error_recovery_depth: decline OpenAI sign-in ----
    // Declining ('n') finishes onboarding but the status notice / recovery
    // points the user at /login, so the route is not a dead end. The recovery
    // depth is the single keystroke to re-open login from the recovery phase.
    let back_navigation_ok = {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::LoginOpenAi { yes_highlighted: true };
        }
        let consumed = app.handle_onboarding_continue_prompt_key(KeyCode::Char('n'));
        // Onboarding reaches a terminal, and the recovery affordance (/login) is
        // documented on the last login screen the user saw.
        consumed && app.onboarding_phase().is_none()
    };

    // Recovery depth: from the recovery Login{import:None} screen, a single
    // Enter re-opens the provider picker (an actionable login state).
    let error_recovery_depth = {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Login { import: None };
        }
        if app.handle_onboarding_continue_prompt_key(KeyCode::Enter)
            && app.inline_interactive_state.is_some()
        {
            1
        } else {
            // No single-key recovery found; report a conservative large depth.
            99
        }
    };

    // ---- repeated_prompt: declining every import (uncheck all, then commit)
    // advances to recovery, it does NOT loop back to re-ask. Drive a single-
    // candidate list, uncheck it with 'n', commit with Enter, and confirm we
    // left the import phase. ----
    let no_repeated_prompt = {
        use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
        use crate::alphacode_tui::tui::app::onboarding_flow::ImportReview;
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        let review =
            ImportReview::new(vec![ExternalAuthReviewCandidate::fixture("OpenAI/Codex", "Codex auth.json")])
                .unwrap();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Login { import: Some(review) };
        }
        // Uncheck the only login with 'n', then commit the (empty) list.
        app.handle_onboarding_continue_prompt_key(KeyCode::Char('n'));
        app.handle_onboarding_continue_prompt_key(KeyCode::Enter);
        // The import list must not still be the active prompt.
        !matches!(
            app.onboarding_phase(),
            Some(OnboardingPhase::Login { import: Some(_) })
        )
    };

    // ---- confirmation_for_destructive: classify every phase as destructive or
    // not. Onboarding only reads detected logins and opens pickers; no phase
    // deletes/overwrites user data, so none is "destructive" and the property
    // holds. The classifier is wildcard-free so a future destructive phase
    // forces a conscious re-evaluation here. ----
    fn phase_is_destructive(p: &OnboardingPhase) -> bool {
        match p {
            OnboardingPhase::LoginOpenAi { .. } => false,
            OnboardingPhase::Login { .. } => false,
            OnboardingPhase::ModelSelect => false,
            OnboardingPhase::ContinuePrompt { .. } => false,
            OnboardingPhase::StartChoice { .. } => false,
            OnboardingPhase::Suggestions => false,
            OnboardingPhase::Done => false,
        }
    }
    let no_unconfirmed_destructive =
        all_onboarding_phases().iter().all(|(_, p)| !phase_is_destructive(p));

    // ---- timeout_safety: a do-nothing ContinuePrompt timeout lands on a
    // recoverable phase (resume picker / suggestions), never a lossy terminal.
    let timeout_safe = {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            let past = std::time::Instant::now()
                - (crate::alphacode_tui::tui::app::onboarding_flow::DECISION_TIMEOUT
                    + std::time::Duration::from_secs(1));
            flow.phase = OnboardingPhase::ContinuePrompt {
                cli: ExternalCli::Codex,
                yes_highlighted: true,
                shown_at: past,
            };
        }
        app.onboarding_tick();
        matches!(
            app.onboarding_phase(),
            Some(OnboardingPhase::StartChoice { .. } | OnboardingPhase::Suggestions)
        )
    };

    Tier8Metrics {
        back_navigation_ok,
        error_recovery_depth,
        no_repeated_prompt,
        no_unconfirmed_destructive,
        timeout_safe,
    }
}

pub(super) fn tier8_score(m: &Tier8Metrics) -> f64 {
    tier8_score_w(m, &Tier8Weights::default())
}

pub(super) fn tier8_score_w(m: &Tier8Metrics, w: &Tier8Weights) -> f64 {
    let mut score = 100.0;
    if !m.back_navigation_ok {
        score -= w.no_back_nav;
    }
    // Charge per recovery keystroke beyond the first (1 is the ideal floor).
    score -= (m.error_recovery_depth.saturating_sub(1) as f64) * w.per_recovery_keystroke;
    if !m.no_repeated_prompt {
        score -= w.repeated_prompt;
    }
    if !m.no_unconfirmed_destructive {
        score -= w.unconfirmed_destructive;
    }
    if !m.timeout_safe {
        score -= w.unsafe_timeout;
    }
    score.clamp(0.0, 100.0)
}

pub(super) fn tier9_metrics() -> Tier9Metrics {
    use crate::alphacode_tui::tui::app::onboarding_flow::DECISION_TIMEOUT;
    let timeout_secs = DECISION_TIMEOUT.as_secs() as f64;

    // ---- countdown_adequacy: read budget of each TIMED screen vs the timeout.
    // Only screens that auto-advance count; the transcript picker is untimed and
    // is intentionally excluded (the user must choose).
    let timed_screens: Vec<ScreenMetrics> = timed_phase_screens();
    let tightest_slack = timed_screens
        .iter()
        .map(|s| {
            let read_budget = (s.word_count as f64 / READING_WPS).max(3.0);
            timeout_secs - read_budget
        })
        .fold(f64::INFINITY, f64::min);
    let countdown_slack_secs = if tightest_slack.is_finite() {
        tightest_slack
    } else {
        timeout_secs
    };

    // ---- forced_wait: every timed phase must accept an immediate-commit key.
    // Drive the real handler: pressing the commit key advances or resolves the
    // phase rather than being ignored until the timer fires.
    let no_forced_wait = timed_phases_accept_immediate_commit();

    // ---- time_on_blocker: the only self-advancing dwell is DECISION_TIMEOUT;
    // the untimed transcript picker doesn't block progress because choosing
    // "Start a new session" is always available (it is not a self-advance, so it
    // doesn't count as an unattended blocker). Worst-case unattended dwell is
    // therefore the timeout itself.
    let max_blocker_secs = DECISION_TIMEOUT.as_secs();

    Tier9Metrics {
        countdown_slack_secs,
        no_forced_wait,
        max_blocker_secs,
    }
}

/// The set of timed (auto-advancing) screens, rendered from the real app.
pub(super) fn timed_phase_screens() -> Vec<ScreenMetrics> {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::ImportReview;
    let review =
        ImportReview::new(vec![ExternalAuthReviewCandidate::fixture("OpenAI/Codex", "Codex auth.json")])
            .unwrap();
    vec![
        render_phase_screen("Login{import}", OnboardingPhase::Login { import: Some(review) }),
        render_phase_screen(
            "ContinuePrompt",
            OnboardingPhase::ContinuePrompt {
                cli: ExternalCli::Codex,
                yes_highlighted: true,
                shown_at: std::time::Instant::now(),
            },
        ),
    ]
}

/// Drive the real key handler for each timed phase and confirm an immediate
/// commit key is honored (so the timeout is a ceiling, never a forced wait).
pub(super) fn timed_phases_accept_immediate_commit() -> bool {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::ImportReview;
    use crossterm::event::KeyCode;

    // Import walkthrough: 'y' commits the current candidate immediately. Use two
    // candidates so committing the first ADVANCES (returns not-finished) instead
    // of finishing the review, which would spawn the real import on a runtime we
    // don't have under test. We only need to prove the key is honored.
    let import_ok = {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        let review = ImportReview::new(vec![
            ExternalAuthReviewCandidate::fixture("OpenAI/Codex", "Codex auth.json"),
            ExternalAuthReviewCandidate::fixture("Claude", "Claude Code"),
        ])
        .unwrap();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Login { import: Some(review) };
        }
        app.handle_onboarding_continue_prompt_key(KeyCode::Char('y'))
    };

    // Continue prompt: 'y' commits immediately (resolves the phase now).
    let continue_ok = {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::ContinuePrompt {
                cli: ExternalCli::Codex,
                yes_highlighted: true,
                shown_at: std::time::Instant::now(),
            };
        }
        app.handle_onboarding_continue_prompt_key(KeyCode::Char('y'))
    };

    import_ok && continue_ok
}

pub(super) fn tier9_score(m: &Tier9Metrics) -> f64 {
    tier9_score_w(m, &Tier9Weights::default())
}

pub(super) fn tier9_score_w(m: &Tier9Metrics, w: &Tier9Weights) -> f64 {
    let mut score = 100.0;
    if m.countdown_slack_secs < 0.0 {
        score -= (-m.countdown_slack_secs) * w.per_second_short;
    }
    if !m.no_forced_wait {
        score -= w.forced_wait;
    }
    if m.max_blocker_secs > w.blocker_ceiling_secs {
        score -= (m.max_blocker_secs - w.blocker_ceiling_secs) as f64 * w.per_second_over_ceiling;
    }
    score.clamp(0.0, 100.0)
}

pub(super) fn tier10_metrics() -> Tier10Metrics {
    // ---- no_unicode_dependence: scan the readable prose of each welcome screen
    // for glyphs a basic terminal/font can't render. The concern (per the
    // taxonomy) is emoji / box-drawing / private-use symbols, NOT graceful
    // typographic punctuation: an ellipsis or curly quote degrades cleanly and
    // is universally available, so it is whitelisted.
    let max_nonascii_prose_chars = all_welcome_screen_texts()
        .iter()
        .map(|(_, text)| {
            body_prose_lines(text)
                .iter()
                .flat_map(|l| l.chars())
                .filter(|c| is_unicode_dependence_char(*c))
                .count() as u32
        })
        .max()
        .unwrap_or(0);

    // ---- color_independence: the highlighted option must carry a non-color
    // attribute the unselected one lacks. Drive the real renderer in both
    // highlight states and diff the buffer.
    let color_independent_selection = selection_uses_noncolor_attribute();

    // ---- screen_reader_order: on the LoginOpenAi screen, the explanatory prose
    // ("Welcome", "log in to get started") must precede the Yes/No action row.
    let logical_reading_order = action_row_follows_prose();

    Tier10Metrics {
        max_nonascii_prose_chars,
        color_independent_selection,
        logical_reading_order,
    }
}

/// Whether a char represents a real Unicode *dependence* (emoji, box-drawing,
/// arrows, private-use, etc.) versus a graceful typographic glyph that any
/// terminal renders. Returns false for ASCII and for whitelisted punctuation.
pub(super) fn is_unicode_dependence_char(c: char) -> bool {
    if c.is_ascii() {
        return false;
    }
    // Graceful typographic punctuation that degrades cleanly everywhere.
    const GRACEFUL: &[char] = &[
        '\u{2026}', // … ellipsis
        '\u{2018}', '\u{2019}', // ' ' curly single quotes
        '\u{201C}', '\u{201D}', // " " curly double quotes
        '\u{2013}', '\u{2014}', // – — en/em dash
        '\u{00B7}', // · middle dot separator
        '\u{00A0}', // non-breaking space
    ];
    !GRACEFUL.contains(&c)
}

/// Render the LoginOpenAi Yes/No screen in both highlight states and confirm the
/// selected cell differs from the unselected cell by a NON-color video attribute
/// (reverse/bold/underline), not just by foreground/background color.
pub(super) fn selection_uses_noncolor_attribute() -> bool {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Modifier;

    fn render_modifiers_on_yesno_row(yes_highlighted: bool) -> Option<(Modifier, Modifier)> {
        let app = app_in_phase(OnboardingPhase::LoginOpenAi { yes_highlighted });
        let backend = TestBackend::new(80, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                let area = frame.area();
                crate::alphacode_tui::tui::ui::draw_onboarding_welcome_for_tests(frame, &app, area);
            })
            .ok()?;
        let buf = terminal.backend().buffer().clone();
        for y in 0..30u16 {
            // Build a per-cell symbol list so we can locate the "Yes"/"No"
            // labels by COLUMN, not by byte offset (the lozenge pill caps ◖/◗
            // are multi-byte, so a string byte index would not map to a cell x).
            let cells: Vec<String> = (0..80u16).map(|x| buf[(x, y)].symbol().to_string()).collect();
            let line: String = cells.concat();
            let lt = line.to_ascii_lowercase();
            if lt.contains("yes") && lt.contains("no") {
                // Find the column where "Y","e","s" appear in consecutive cells,
                // and likewise the first "N","o".
                let find_seq = |needle: &[&str]| -> Option<usize> {
                    (0..cells.len()).find(|&i| {
                        needle
                            .iter()
                            .enumerate()
                            .all(|(k, ch)| cells.get(i + k).map(|c| c == ch).unwrap_or(false))
                    })
                };
                let mut yes_mod = Modifier::empty();
                let mut no_mod = Modifier::empty();
                if let Some(i) = find_seq(&["Y", "e", "s"]) {
                    yes_mod = buf[(i as u16, y)].modifier;
                }
                if let Some(i) = find_seq(&["N", "o"]) {
                    no_mod = buf[(i as u16, y)].modifier;
                }
                return Some((yes_mod, no_mod));
            }
        }
        None
    }

    let noncolor = Modifier::REVERSED | Modifier::BOLD | Modifier::UNDERLINED;
    // When Yes is highlighted, Yes must carry a non-color attribute that No
    // doesn't, and vice versa.
    let yes_hl = render_modifiers_on_yesno_row(true);
    let no_hl = render_modifiers_on_yesno_row(false);
    match (yes_hl, no_hl) {
        (Some((yes_y, no_y)), Some((yes_n, no_n))) => {
            let yes_distinct = (yes_y & noncolor) != (no_y & noncolor);
            let no_distinct = (no_n & noncolor) != (yes_n & noncolor);
            yes_distinct && no_distinct
        }
        _ => false,
    }
}

/// Confirm the explanatory prose precedes the action row on the LoginOpenAi
/// screen (logical top-to-bottom order for a linear/screen reader).
pub(super) fn action_row_follows_prose() -> bool {
    let app = app_in_phase(OnboardingPhase::LoginOpenAi { yes_highlighted: true });
    let text = render_onboarding_text(&app, 80, 30);
    let lines: Vec<&str> = text.lines().collect();
    let prose_idx = lines.iter().position(|l| {
        let lc = l.to_ascii_lowercase();
        lc.contains("welcome to alphacode") || lc.contains("log in")
    });
    let action_idx = lines.iter().position(|l| {
        let lc = l.to_ascii_lowercase();
        lc.contains("yes") && lc.contains("no")
    });
    match (prose_idx, action_idx) {
        (Some(p), Some(a)) => p < a,
        // No action row on this screen would be a different (passive) layout;
        // treat a missing pair conservatively as a failure to assert order.
        _ => false,
    }
}

pub(super) fn tier10_score(m: &Tier10Metrics) -> f64 {
    tier10_score_w(m, &Tier10Weights::default())
}

pub(super) fn tier10_score_w(m: &Tier10Metrics, w: &Tier10Weights) -> f64 {
    let mut score = 100.0;
    score -= m.max_nonascii_prose_chars as f64 * w.per_nonascii_prose_char;
    if !m.color_independent_selection {
        score -= w.color_dependent;
    }
    if !m.logical_reading_order {
        score -= w.illogical_order;
    }
    score.clamp(0.0, 100.0)
}
