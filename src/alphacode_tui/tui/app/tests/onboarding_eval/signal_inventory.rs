//! Signal inventory.
use super::*;

/// Layer A: the declared signal universe for onboarding efficiency.
pub(super) fn signal_registry() -> Vec<SignalSpec> {
    use FeatureClass::*;
    use SignalStatus::*;
    vec![
        // ---- Scored (wired into Tier 1) ----
        SignalSpec { name: "keystrokes", status: Scored, rationale: "Tier1.per_keystroke", owns_feature: None },
        SignalSpec { name: "decisions", status: Scored, rationale: "Tier1.per_decision", owns_feature: InteractiveOptions },
        SignalSpec { name: "screens", status: Scored, rationale: "Tier1.per_extra_screen", owns_feature: None },
        SignalSpec { name: "reaches_ready", status: Scored, rationale: "Tier1.not_ready", owns_feature: None },
        // ---- Scored (wired into Tier 3) ----
        SignalSpec { name: "word_count", status: Scored, rationale: "Tier3.per_excess_word (reading load)", owns_feature: None },
        SignalSpec { name: "keyhint_consistency", status: Scored, rationale: "Tier3.inconsistent_keyhint", owns_feature: None },
        SignalSpec { name: "escape_hatch", status: Scored, rationale: "Tier3.no_escape_hatch", owns_feature: Command },
        SignalSpec { name: "countdown_present", status: Scored, rationale: "covered via word_count + keyhint on timed yes/no screens", owns_feature: Countdown },
        SignalSpec { name: "suggestion_list", status: Scored, rationale: "covered via word_count on the Suggestions screen", owns_feature: List },
        // ---- Scored (wired into Tier 4: content & robustness) ----
        SignalSpec { name: "terminology_consistency", status: Scored, rationale: "Tier4.inconsistent_terminology (one verb for 'log in' across screens)", owns_feature: None },
        SignalSpec { name: "progress_visibility", status: Scored, rationale: "Tier4.no_progress ('N of M' in multi-step contexts)", owns_feature: None },
        SignalSpec { name: "default_safety", status: Scored, rationale: "Tier4.unsafe_default (timed auto-commit lands on a recoverable outcome)", owns_feature: None },
        SignalSpec { name: "narrow_terminal_safety", status: Scored, rationale: "Tier4.narrow_breaks (core Yes/No options survive a 50-col terminal)", owns_feature: None },
        // ---- Scored (wired into Tier 5: path efficiency over the flow graph) ----
        SignalSpec { name: "min_vs_actual_path", status: Scored, rationale: "Tier5.per_excess_keystroke (default path vs graph-shortest to ready)", owns_feature: None },
        SignalSpec { name: "first_input_latency", status: Scored, rationale: "Tier5.per_latency_keystroke (keystrokes before the first real action)", owns_feature: None },
        SignalSpec { name: "irreducible_decisions", status: Scored, rationale: "Tier5.per_irreducible_decision (forced choices with no auto default)", owns_feature: None },
        SignalSpec { name: "dead_end_screens", status: Scored, rationale: "Tier5.per_dead_end (non-terminal node with no forward edge)", owns_feature: None },
        SignalSpec { name: "cycle_freedom", status: Scored, rationale: "Tier5.has_cycle (flow graph must be a DAG)", owns_feature: None },
        // ---- Scored (wired into Tier 6: cognitive load per screen) ----
        SignalSpec { name: "reading_grade_level", status: Scored, rationale: "Tier6.per_excess_grade (Flesch-Kincaid over real body prose)", owns_feature: None },
        SignalSpec { name: "options_per_screen", status: Scored, rationale: "Tier6.per_excess_option (Hick's law on simultaneous choices)", owns_feature: InteractiveOptions },
        SignalSpec { name: "jargon_density", status: Scored, rationale: "Tier6.per_jargon_per_100w (unexplained technical terms)", owns_feature: None },
        SignalSpec { name: "new_concepts_per_screen", status: Scored, rationale: "Tier6.per_excess_concept (distinct domain concepts introduced)", owns_feature: None },
        SignalSpec { name: "number_of_questions", status: Scored, rationale: "Tier6.per_question_over_one (interrogatives to resolve)", owns_feature: None },
        SignalSpec { name: "negation_count", status: Scored, rationale: "Tier6.per_negation (confusing don't/not/never phrasing)", owns_feature: None },
        // ---- Scored (wired into Tier 7: clarity & guidance) ----
        SignalSpec { name: "single_primary_action", status: Scored, rationale: "Tier7.per_extra_action (one CTA/question per screen)", owns_feature: None },
        SignalSpec { name: "action_verb_clarity", status: Scored, rationale: "Tier7.verb_unclear (instructions lead with an imperative verb)", owns_feature: None },
        SignalSpec { name: "next_step_visibility", status: Scored, rationale: "Tier7.no_next_step (screen says what happens next)", owns_feature: None },
        SignalSpec { name: "expectation_setting", status: Scored, rationale: "Tier7.no_expectation (multi-step context states scope up front)", owns_feature: None },
        // ---- Scored (wired into Tier 8: reversibility & error handling) ----
        SignalSpec { name: "back_navigation", status: Scored, rationale: "Tier8.no_back_nav (a declined choice still offers a real recovery route, driven on the app)", owns_feature: None },
        SignalSpec { name: "error_recovery_depth", status: Scored, rationale: "Tier8.per_recovery_keystroke (keystrokes from a declined branch back to an actionable login state)", owns_feature: None },
        SignalSpec { name: "repeated_prompt", status: Scored, rationale: "Tier8.repeated_prompt (an answered decision is not re-asked in the real transitions)", owns_feature: None },
        SignalSpec { name: "confirmation_for_destructive", status: Scored, rationale: "Tier8.unconfirmed_destructive (wildcard-free phase classifier: no phase mutates user data without a choice)", owns_feature: None },
        SignalSpec { name: "timeout_safety", status: Scored, rationale: "Tier8.unsafe_timeout (do-nothing DECISION_TIMEOUT lands on a recoverable phase)", owns_feature: None },
        // ---- Scored (wired into Tier 9: timing & pacing) ----
        SignalSpec { name: "countdown_adequacy", status: Scored, rationale: "Tier9.per_second_short (DECISION_TIMEOUT covers each timed screen's read budget at READING_WPS)", owns_feature: None },
        SignalSpec { name: "forced_wait", status: Scored, rationale: "Tier9.forced_wait (every timed phase honors an immediate-commit key, verified on the app)", owns_feature: None },
        SignalSpec { name: "time_on_blocker", status: Scored, rationale: "Tier9.per_second_over_ceiling (worst-case unattended dwell is bounded by DECISION_TIMEOUT)", owns_feature: None },
        // ---- Scored (Layer C: structural / on-screen feature ownership) ----
        // These bind a registry signal to a specific on-screen feature class so
        // the completeness tripwire (Layer C) can prove every visible structural
        // dimension is owned. They drive the REAL full-app render of the provider
        // picker, a surface the welcome card alone never shows.
        SignalSpec { name: "interactive_options", status: Scored, rationale: "owns the Yes/No selector class (also counted by Tier1.decisions)", owns_feature: InteractiveOptions },
        SignalSpec { name: "command_affordance", status: Scored, rationale: "owns typed-command screens (/login, /model); also Tier3.escape_hatch", owns_feature: Command },
        SignalSpec { name: "input_field_present", status: Scored, rationale: "owns the provider picker's type-to-filter input surface (full-app render)", owns_feature: InputField },
        // ---- Scored (wired into Tier 10: accessibility & robustness) ----
        SignalSpec { name: "no_unicode_dependence", status: Scored, rationale: "Tier10.per_nonascii_prose_char (load-bearing prose is ASCII-legible; logo is decorative)", owns_feature: None },
        SignalSpec { name: "color_independence", status: Scored, rationale: "Tier10.color_dependent (selection marked by a non-color video attribute, verified on the buffer)", owns_feature: None },
        SignalSpec { name: "screen_reader_order", status: Scored, rationale: "Tier10.illogical_order (prose precedes the action row for linear reading)", owns_feature: None },
        // ---- Deferred (matters, not yet scored, with reason) ----
        // ---- Rejected (out of scope by construction) ----
        SignalSpec { name: "color_contrast", status: Rejected, rationale: "not derivable from the text buffer the evaluator reads", owns_feature: None },
        SignalSpec { name: "visual_hierarchy", status: Rejected, rationale: "layout/eye-tracking concern; not measurable offline without users", owns_feature: None },
        // These are genuinely valuable but FUNDAMENTALLY need real users or live
        // telemetry, which this evaluator refuses to collect by design. Listing
        // them keeps the rejection conscious (not a silent omission) and documents
        // exactly why each is out of scope for an offline, data-free evaluator.
        SignalSpec { name: "actual_completion_rate", status: Rejected, rationale: "needs a real-user funnel; the evaluator scores the artifact, never collects user data", owns_feature: None },
        SignalSpec { name: "time_to_value_real", status: Rejected, rationale: "wall-clock time-to-first-value needs live telemetry; we only bound the flow's own timing (Tier 9)", owns_feature: None },
        SignalSpec { name: "subjective_confusion", status: Rejected, rationale: "needs surveys / think-aloud; proxied (not replaced) by Tier 6 cognitive-load signals", owns_feature: None },
        SignalSpec { name: "drop_off_point", status: Rejected, rationale: "needs analytics on real sessions; proxied structurally by Tier 5 dead_end_screens", owns_feature: None },
    ]
}

/// Layer C: detect which feature classes a rendered screen actually contains.
pub(super) fn detect_feature_classes(text: &str) -> Vec<FeatureClass> {
    let lower = text.to_ascii_lowercase();
    let mut found = Vec::new();
    if text.contains("( Yes )") || (text.contains("Yes") && text.contains("No")) {
        found.push(FeatureClass::InteractiveOptions);
    }
    // A countdown: "auto-selects in 12s" / "in 60s" / "automatically in 9s".
    if lower.contains("auto-selects in") || lower.contains("automatically in") {
        found.push(FeatureClass::Countdown);
    }
    // A numbered list, or a multi-row selectable list (the provider picker's
    // boxed rows with a "▸" selection caret over several entries).
    if text.contains("[1]")
        || lower.contains("press 1-")
        || (text.contains('▸') && text.matches("setup").count() >= 2)
    {
        found.push(FeatureClass::List);
    }
    // A typed command.
    if text.contains('/') && (lower.contains("/login") || lower.contains("/model") || lower.contains("type /")) {
        found.push(FeatureClass::Command);
    }
    // A free-text input / filter field: the provider picker shows a status line
    // and a row of selectable PROVIDER/ACTION columns you type to filter; the
    // boxed header "ITEM ... ACTION" plus the "1>" composer prompt is the typed
    // entry affordance the user can fall through to.
    if text.contains("ITEM") && lower.contains("provider") && lower.contains("action") {
        found.push(FeatureClass::InputField);
    }
    if found.is_empty() {
        found.push(FeatureClass::None);
    }
    found
}

/// Every user-facing welcome screen, rendered to text, for the Layer C probe.
pub(super) fn all_welcome_screen_texts() -> Vec<(&'static str, String)> {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::ImportReview;
    let now = std::time::Instant::now();
    let review =
        ImportReview::new(vec![ExternalAuthReviewCandidate::fixture("OpenAI/Codex", "Codex auth.json")])
            .unwrap();
    let phases: Vec<(&'static str, OnboardingPhase)> = vec![
        ("LoginOpenAi", OnboardingPhase::LoginOpenAi { yes_highlighted: true }),
        ("Login{import}", OnboardingPhase::Login { import: Some(review) }),
        ("Login{recovery}", OnboardingPhase::Login { import: None }),
        (
            "ContinuePrompt",
            OnboardingPhase::ContinuePrompt { cli: ExternalCli::Codex, yes_highlighted: true, shown_at: now },
        ),
        ("Suggestions", OnboardingPhase::Suggestions),
    ];
    phases
        .into_iter()
        .map(|(label, phase)| {
            let app = app_in_phase(phase);
            (label, render_onboarding_text(&app, 80, 30))
        })
        .collect()
}

/// Layer C probe surfaces: every welcome screen PLUS the provider-login picker.
/// The picker is a real onboarding surface the welcome card alone never renders
/// (a long selectable List with a type-to-filter InputField and Command
/// affordances), so structural ownership must see it. Kept separate from
/// `all_welcome_screen_texts` because the picker's terse list chrome is not
/// readable "prose" and would skew the per-screen prose rubrics.
pub(super) fn all_probe_surface_texts() -> Vec<(&'static str, String)> {
    let mut out = all_welcome_screen_texts();
    out.push(("LoginPicker", render_login_picker_overlay_text()));
    out
}

/// Drive the real app into the open provider-login picker and render the FULL
/// app frame (welcome card + inline picker overlay) to text.
pub(super) fn render_login_picker_overlay_text() -> String {
    use crossterm::event::KeyCode;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let mut app = create_test_app();
    app.onboarding_flow = None;
    app.begin_onboarding_flow_at_login();
    if let Some(flow) = app.onboarding_flow.as_mut() {
        flow.phase = OnboardingPhase::Login { import: None };
    }
    // Enter opens the inline provider picker from the recovery screen.
    app.handle_onboarding_continue_prompt_key(KeyCode::Enter);

    let backend = TestBackend::new(90, 36);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, &app as &dyn crate::alphacode_tui::tui::TuiState))
        .unwrap();
    let buffer = terminal.backend().buffer().clone();
    let mut rows: Vec<String> = Vec::new();
    for y in 0..36u16 {
        let mut row = String::new();
        for x in 0..90u16 {
            row.push_str(buffer[(x, y)].symbol());
        }
        rows.push(row.trim_end().to_string());
    }
    rows.join("\n")
}
