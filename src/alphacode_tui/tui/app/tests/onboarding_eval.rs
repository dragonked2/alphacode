// Offline onboarding-efficiency evaluator.
//
// We cannot (and do not want to) collect data from real users, so instead of
// measuring a live funnel we treat the onboarding flow as an artifact and score
// the artifact. The evaluator drives the REAL `App` state machine and renders
// the REAL onboarding screens, so its numbers describe production, not a mock.
//
// Four tiers (see the team discussion):
//
//   Tier 0  meta / coverage  - how much of the flow we actually score, and a
//                              fidelity guard so the evaluator can't silently
//                              drift from the real state machine.
//   Tier 1  static flow      - structural counts over the flow graph: in-TUI
//                              keystrokes, decision points, screens-to-ready,
//                              dead-ends. Pure counting, no judgment.
//   Tier 3  screen quality   - per-screen rubric scored from the REAL rendered
//                              copy: reading load, key-hint consistency, an
//                              escape hatch (skip/anytime/optional).
//
//   (Tier 2 - simulated journeys - is folded into Tier 1 here: we drive the
//    real app to validate every authored edge, so the "static" table is itself
//    simulation-checked.)
//
// Run the human-readable scorecard with:
//   cargo test -p alphacode-tui onboarding_eval_scorecard -- --nocapture
//
// NOTE: `include!`d into `crate::alphacode_tui::tui::app::tests`, which already imports the
// onboarding types and the `render_onboarding_text` / `create_test_app` test
// helpers (from onboarding_flow.rs / onboarding_golden.rs / support_failover).
// Reference shared items directly; do not re-import to avoid duplicate-import
// errors.

// ---------------------------------------------------------------------------
// Tier 0: screen coverage via an exhaustive, wildcard-free classifier.
//
// Every `OnboardingPhase` variant MUST be named here. There is intentionally no
// `_ =>` arm: adding a new phase to the enum will fail to compile until someone
// classifies (and therefore scores) it. That is the anti-drift guarantee.
// ---------------------------------------------------------------------------

/// How a phase surfaces to the user, for scoring purposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScreenSurface {
    /// Rendered by the onboarding welcome body (`draw_onboarding_welcome`).
    WelcomeBody,
    /// Rendered as the action-only onboarding picker overlay.
    PickerOverlay,
    /// Transient/auto-advancing: never rests in front of the user.
    Transient,
    /// Terminal: onboarding is over, the normal UI takes over.
    Terminal,
}

// ---------------------------------------------------------------------------
// Tier 1: static flow graph. Each entry path is authored as data, then the
// counts are derived. Selected edges are independently driven through the REAL
// app in the fidelity tests below, so the table cannot silently diverge.
// ---------------------------------------------------------------------------

/// One screen the user must clear on an entry path.
struct Step {
    /// Phase label (for the report / cross-referencing the phase table).
    #[allow(dead_code)]
    phase: &'static str,
    /// In-TUI keystrokes to advance on the happy (default) path.
    keystrokes: u32,
    /// Whether this screen forces a yes/no or pick decision.
    is_decision: bool,
    /// Whether advancing crosses an external boundary (e.g. browser OAuth) that
    /// is outside our keystroke budget but is still real user effort/time.
    external_boundary: bool,
}

struct Path {
    name: &'static str,
    /// How common we expect this path to be for brand-new users (weight for the
    /// composite). Does not need to be precise; it just stops a rare recovery
    /// path from dominating the headline number.
    weight: f64,
    steps: Vec<Step>,
    /// Does the happy path end with the user able to type a real prompt with a
    /// working login? (Decline paths reach a resting screen but still need a
    /// login, so they are "settled" but not "ready".)
    reaches_ready: bool,
}

struct PathMetrics {
    keystrokes: u32,
    decisions: u32,
    screens: u32,
    external_boundaries: u32,
    reaches_ready: bool,
}

/// Tunable Tier 1 weights, factored out so the meta-evaluation layer can
/// perturb them for sensitivity analysis. The `default()` values are the ones
/// used by the live scorecard.
#[derive(Clone, Copy)]
struct Tier1Weights {
    per_keystroke: f64,
    per_decision: f64,
    per_extra_screen: f64,
    not_ready: f64,
}

impl Default for Tier1Weights {
    fn default() -> Self {
        Self {
            per_keystroke: 6.0,
            per_decision: 8.0,
            per_extra_screen: 5.0,
            not_ready: 20.0,
        }
    }
}

// ---------------------------------------------------------------------------
// Tier 3: per-screen quality, scored from the REAL rendered copy.
// ---------------------------------------------------------------------------

/// The canonical Yes/No selector affordance. The real screens render the
/// choice as a pair of rounded lozenge pills (`◖ Yes ◗   ◖ No ◗`); the selected
/// option is a filled capsule and the other a hollow outline, so the selection
/// is shown VISUALLY, not via a sentence. Tier 3 checks every yes/no screen
/// renders this same pill row (consistency = lower learning cost).
const CANONICAL_YESNO_PILL: &str = "Yes \u{25D7}";
/// A pill end-cap glyph (the rounded lozenge end), signalling the capsule shape.
const YESNO_PILL_CHEVRON: &str = "\u{25D6}";

struct ScreenMetrics {
    label: &'static str,
    line_count: u32,
    word_count: u32,
    is_yesno: bool,
    keyhint_consistent: bool,
    has_escape_hatch: bool,
}

fn render_phase_screen(label: &'static str, phase: OnboardingPhase) -> ScreenMetrics {
    let app = app_in_phase(phase);
    let text = render_onboarding_text(&app, 80, 30);
    let is_yesno = text.contains(CANONICAL_YESNO_PILL) || text.contains("Yes") && text.contains("No");
    // Reading load must be measured from the human body prose only, NOT the raw
    // buffer. The raw buffer also contains the decorative idle donut, whose lit
    // glyph count varies with wall-clock `animation_elapsed()` (so the raw count
    // is both non-deterministic AND counts pure decoration as "words to read").
    // `body_prose_lines` strips the telemetry header, the ASCII art, and the
    // Yes/No pill row, leaving exactly the sentences the user must read - the
    // same chrome-stripping Tier 6 already relies on.
    let prose = body_prose_lines(&text);
    let line_count = prose.len() as u32;
    let word_count = prose
        .iter()
        .map(|l| l.split_whitespace().count())
        .sum::<usize>() as u32;
    // A yes/no screen is consistent when it renders one of the two canonical
    // affordances:
    //   * the single-prompt pill row: `◖ Yes ◗` / `◖ No ◗` lozenge capsules, or
    //   * the per-login import list: a "Yes"/"No" header above filled/hollow
    //     circle columns, with a `> ` cursor gutter for movability.
    let canonical_pill = text.contains(CANONICAL_YESNO_PILL)
        && text.contains("No \u{25D7}")
        && text.contains(YESNO_PILL_CHEVRON);
    let canonical_import_list =
        text.contains('●') && text.contains('○') && text.contains("> ");
    let keyhint_consistent = !is_yesno || canonical_pill || canonical_import_list;
    let lower = text.to_ascii_lowercase();
    let has_escape_hatch = lower.contains("skip")
        || lower.contains("anytime")
        || lower.contains("/login")
        || lower.contains("optional")
        || lower.contains("type anything");
    ScreenMetrics {
        label,
        line_count,
        word_count,
        is_yesno,
        keyhint_consistent,
        has_escape_hatch,
    }
}

/// Tier 3 score for one screen, 0..=100. Reading load dominates; consistency and
/// an escape hatch are smaller bonuses.
fn tier3_screen_score(m: &ScreenMetrics) -> f64 {
    tier3_screen_score_w(m, &Tier3Weights::default())
}

/// Tunable Tier 3 weights, factored out for sensitivity analysis.
#[derive(Clone, Copy)]
struct Tier3Weights {
    word_budget: u32,
    per_excess_word: f64,
    inconsistent_keyhint: f64,
    no_escape_hatch: f64,
}

impl Default for Tier3Weights {
    fn default() -> Self {
        Self {
            word_budget: 45,
            per_excess_word: 1.2,
            inconsistent_keyhint: 15.0,
            no_escape_hatch: 10.0,
        }
    }
}

fn tier3_screen_score_w(m: &ScreenMetrics, w: &Tier3Weights) -> f64 {
    let mut score = 100.0;
    // Reading load: the telemetry header (~3 lines) is fixed overhead, so a
    // lean screen sits around 8-12 lines. Penalize words past a comfortable
    // budget (telemetry + title + one prompt + options + hint).
    if m.word_count > w.word_budget {
        score -= (m.word_count - w.word_budget) as f64 * w.per_excess_word;
    }
    if m.is_yesno && !m.keyhint_consistent {
        score -= w.inconsistent_keyhint;
    }
    if !m.has_escape_hatch {
        score -= w.no_escape_hatch;
    }
    score.clamp(0.0, 100.0)
}

/// Screens we score for Tier 3. Each is a real, user-visible welcome screen.
fn tier3_screens() -> Vec<ScreenMetrics> {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::ImportReview;
    let now = std::time::Instant::now();
    let review =
        ImportReview::new(vec![ExternalAuthReviewCandidate::fixture("OpenAI/Codex", "Codex auth.json")])
            .unwrap();
    vec![
        render_phase_screen("LoginOpenAi", OnboardingPhase::LoginOpenAi { yes_highlighted: true }),
        render_phase_screen("Login{import}", OnboardingPhase::Login { import: Some(review) }),
        render_phase_screen("Login{recovery}", OnboardingPhase::Login { import: None }),
        render_phase_screen(
            "ContinuePrompt",
            OnboardingPhase::ContinuePrompt {
                cli: ExternalCli::Codex,
                yes_highlighted: true,
                shown_at: now,
            },
        ),
        render_phase_screen("Suggestions", OnboardingPhase::Suggestions),
    ]
}

// ---------------------------------------------------------------------------
// Tier 4: content & robustness. Cross-screen and behavioral signals that the
// per-screen Tier 3 rubric cannot see, each measured from the REAL screens or
// by driving the REAL app:
//
//   * terminology_consistency - the same concept is named the same way across
//     every screen (e.g. the human prose says "log in", never also "sign in").
//   * progress_visibility      - a multi-step context tells the user where they
//     are ("Login 1 of 2"), so a sequence never feels open-ended.
//   * default_safety           - when a timed decision auto-commits, the default
//     lands on a non-destructive / recoverable outcome.
//   * narrow_terminal_safety   - the core affordances (the Yes/No options) still
//     render on a cramped terminal.
//
// These are deliberately the signals that ARE derivable offline. Several
// neighbours (min-path overhead, back-navigation depth, jargon density) are
// left Deferred in the registry because an honest measurement needs more
// machinery than we have; we do not fake them as Scored.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Tier4Metrics {
    /// The login concept is phrased consistently across all welcome screens.
    terminology_consistent: bool,
    /// A multi-step context surfaces "N of M" position.
    progress_visible: bool,
    /// A timed auto-commit resolves to a non-destructive default.
    default_safe: bool,
    /// The Yes/No options survive a cramped (50-col) terminal.
    narrow_options_survive: bool,
}

/// Detect whether the human-facing prose names the login concept consistently.
/// The canonical phrasing is the two-word verb "log in". A drift to "sign in"
/// or the one-word "login" *as a verb in prose* (the `/login` command is fine)
/// is an inconsistency. Measured over the real rendered welcome screens.
fn terminology_is_consistent(screens: &[(&'static str, String)]) -> bool {
    for (_, text) in screens {
        let lower = text.to_ascii_lowercase();
        // A competing synonym for the same action is a hard inconsistency.
        if lower.contains("sign in") || lower.contains("sign-in") || lower.contains("log on") {
            return false;
        }
        // "login" as a standalone prose word (not the `/login` command, the
        // "Login N of M" progress label, or the legitimate NOUN) would compete
        // with the verb "log in". English distinguishes the noun "a login" / "N
        // logins" (a stored credential) from the verb "to log in"; only the verb
        // spelling "login" is the drift we guard against.
        let words: Vec<&str> = lower.split_whitespace().collect();
        for (i, raw) in words.iter().enumerate() {
            let w = raw.trim_matches(|c: char| !c.is_ascii_alphabetic());
            // Plural "logins" is unambiguously the noun (credentials), allowed.
            if w == "logins" {
                continue;
            }
            if w == "login" {
                // Allowed: the `/login` command token and the "Login N of M"
                // progress header. Both are recognizable by their surroundings.
                let is_command = raw.contains('/');
                let is_progress_header = lower.contains("login 1 of") || lower.contains("login 2 of");
                // Allowed: the NOUN "login" (a credential), recognizable when
                // preceded by a determiner/quantifier ("existing login", "1
                // login", "a login", "your login").
                let prev = i.checked_sub(1).and_then(|j| words.get(j)).copied().unwrap_or("");
                let prev_w = prev.trim_matches(|c: char| !c.is_ascii_alphanumeric());
                let is_noun = matches!(prev_w, "existing" | "detected" | "saved" | "selected" | "a" | "an" | "your" | "one")
                    || prev_w.chars().all(|c| c.is_ascii_digit()) && !prev_w.is_empty();
                if !is_command && !is_progress_header && !is_noun {
                    return false;
                }
            }
        }
    }
    true
}

/// Compute the four Tier 4 signals by reading the real screens and driving the
/// real app. `with_temp_alphacode_home` must already be active.
fn tier4_metrics() -> Tier4Metrics {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::ImportReview;

    // ---- terminology_consistency: scan every welcome screen's prose ----
    let terminology_consistent = terminology_is_consistent(&all_welcome_screen_texts());

    // ---- progress_visibility: the multi-login import is a multi-step context
    // and must set scope up front. The default summary screen does this by
    // (a) stating the total in the headline ("We found N existing logins") and
    // (b) showing all N logins as visible rows at once, so the user always
    // knows how many there are and what they are. We verify both: the counted
    // headline AND that every detected login is actually listed. Rendered from
    // the real screen. ----
    let review = ImportReview::new(vec![
        ExternalAuthReviewCandidate::fixture("OpenAI/Codex", "Codex auth.json"),
        ExternalAuthReviewCandidate::fixture("Claude", "Claude Code"),
    ])
    .unwrap();
    let multi = app_in_phase(OnboardingPhase::Login { import: Some(review) });
    let multi_text = render_onboarding_text(&multi, 80, 30).to_ascii_lowercase();
    let states_total = multi_text.contains("we found 2 existing logins");
    let lists_all = multi_text.contains("openai/codex") && multi_text.contains("claude");
    let progress_visible = states_total && lists_all;

    // ---- default_safety: drive the real ContinuePrompt timeout. The highlighted
    // default is "Yes", and a timeout must resolve to a non-destructive outcome
    // (open the resume picker), never silently discard the user's history. ----
    let default_safe = {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            // Place the prompt in the past so the decision has already timed out.
            let past = std::time::Instant::now()
                - (crate::alphacode_tui::tui::app::onboarding_flow::DECISION_TIMEOUT
                    + std::time::Duration::from_secs(1));
            flow.phase = OnboardingPhase::ContinuePrompt {
                cli: ExternalCli::Codex,
                yes_highlighted: true,
                shown_at: past,
            };
        }
        // Tick the flow: the timeout fires and auto-commits the highlighted Yes.
        app.onboarding_tick();
        // A SAFE default lands on a recoverable phase the user can still act on
        // (the resume picker, or the suggestion cards when no transcript exists)
        // rather than a terminal that silently discards their session. An UNSAFE
        // default would be `Done` (login/session lost) or leaving the flow.
        matches!(
            app.onboarding_phase(),
            Some(OnboardingPhase::StartChoice { .. } | OnboardingPhase::Suggestions)
        )
    };

    // ---- narrow_terminal_safety: the core Yes/No affordance must still render
    // on a cramped 50-col terminal (real renderer, smaller buffer). ----
    let narrow = app_in_phase(OnboardingPhase::LoginOpenAi { yes_highlighted: true });
    let narrow_text = render_onboarding_text(&narrow, 50, 30);
    let narrow_options_survive = narrow_text.contains("Yes") && narrow_text.contains("No");

    Tier4Metrics {
        terminology_consistent,
        progress_visible,
        default_safe,
        narrow_options_survive,
    }
}

/// Tunable Tier 4 weights, factored out for the meta sensitivity analysis.
#[derive(Clone, Copy)]
struct Tier4Weights {
    inconsistent_terminology: f64,
    no_progress: f64,
    unsafe_default: f64,
    narrow_breaks: f64,
}

impl Default for Tier4Weights {
    fn default() -> Self {
        Self {
            inconsistent_terminology: 25.0,
            no_progress: 15.0,
            unsafe_default: 30.0,
            narrow_breaks: 20.0,
        }
    }
}

fn tier4_score(m: &Tier4Metrics) -> f64 {
    tier4_score_w(m, &Tier4Weights::default())
}

fn tier4_score_w(m: &Tier4Metrics, w: &Tier4Weights) -> f64 {
    let mut score = 100.0;
    if !m.terminology_consistent {
        score -= w.inconsistent_terminology;
    }
    if !m.progress_visible {
        score -= w.no_progress;
    }
    if !m.default_safe {
        score -= w.unsafe_default;
    }
    if !m.narrow_options_survive {
        score -= w.narrow_breaks;
    }
    score.clamp(0.0, 100.0)
}

// ---------------------------------------------------------------------------
// Tier 5: path-efficiency over a REAL flow graph.
//
// Tier 1 counts keystrokes along authored happy paths; this tier builds the
// flow as a graph (nodes = onboarding phases + a virtual Start, edges = the
// authored transitions with their keystroke cost) and derives structural
// efficiency properties that per-path counting cannot see:
//
//   * min_vs_actual_path  - for each entry scenario, the authored default path
//     vs the graph-shortest route to a ready state (excess keystrokes).
//   * first_input_latency - keystrokes a user spends before the first real
//     action (a pure intro screen would push this above 0).
//   * irreducible_decisions - decisions with no timeout/auto default, i.e. ones
//     the user is forced to answer to proceed.
//   * dead_end_screens    - non-terminal nodes with no forward transition.
//   * cycle_freedom       - the flow graph is a DAG (no accidental loops).
//
// Anti-drift: `phase_to_node` is a wildcard-free match over `OnboardingPhase`,
// so a new phase fails to compile until it is placed in the graph.
// ---------------------------------------------------------------------------

/// A node in the onboarding flow graph. `Start` is a virtual entry point; every
/// other node corresponds to a real `OnboardingPhase`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum GraphNode {
    Start,
    LoginOpenAi,
    LoginImport,
    LoginRecovery,
    ModelSelect,
    ContinuePrompt,
    StartChoice,
    Suggestions,
    Done,
}

/// Per-node structural properties used by the path-efficiency metrics.
struct NodeProps {
    /// The user must make a Yes/No or pick choice here.
    is_decision: bool,
    /// A timeout/auto default exists, so the user is NOT forced to answer.
    has_default: bool,
    /// Reaching this node means onboarding succeeded (user can type a prompt).
    is_ready: bool,
    /// No further onboarding transitions leave this node (it is an exit).
    is_terminal: bool,
}

/// One directed transition in the flow graph.
struct Edge {
    from: GraphNode,
    to: GraphNode,
    /// In-TUI keystrokes to traverse this edge on the default path.
    keystrokes: u32,
}

#[derive(Clone, Copy)]
struct Tier5Metrics {
    /// Weighted excess keystrokes (authored default path vs graph shortest) to
    /// reach a ready state, summed over entry scenarios.
    excess_keystrokes: f64,
    /// Worst-case keystrokes before the first real action across entry paths.
    first_input_latency: u32,
    /// Count of decisions on common paths that cannot be defaulted away.
    irreducible_decisions: u32,
    /// Non-terminal nodes with no outgoing transition.
    dead_end_screens: u32,
    /// The flow graph is a DAG.
    acyclic: bool,
}

/// Tunable Tier 5 weights for the meta sensitivity analysis.
#[derive(Clone, Copy)]
struct Tier5Weights {
    per_excess_keystroke: f64,
    per_latency_keystroke: f64,
    per_irreducible_decision: f64,
    per_dead_end: f64,
    has_cycle: f64,
}

impl Default for Tier5Weights {
    fn default() -> Self {
        Self {
            per_excess_keystroke: 12.0,
            per_latency_keystroke: 10.0,
            // Some forced decisions are legitimate (you must choose to log in),
            // so this is a gentle nudge, not a heavy penalty.
            per_irreducible_decision: 4.0,
            per_dead_end: 25.0,
            has_cycle: 30.0,
        }
    }
}

/// A small, explicit jargon lexicon: technical terms a brand-new user may not
/// know without explanation. Kept deliberately short and reviewable.
const JARGON_TERMS: &[&str] = &[
    "oauth", "api", "endpoint", "token", "cli", "env", "provider", "transcript",
];

/// Domain "concepts" the onboarding introduces, grouped by synonym so a single
/// idea phrased two ways counts ONCE. The login concept in particular surfaces
/// as both the prose verb "log in" and the `/login` command on the same screen;
/// charging the user for two "new concepts" there double-counts one idea (the
/// same class of inflation the Tier 3 donut fix removed). Used to count how many
/// distinct new ideas a single screen puts in front of the user.
const CONCEPT_GROUPS: &[&[&str]] = &[
    &["login", "log in"],
    &["provider"],
    &["import"],
    &["session"],
    &["model"],
    &["resume"],
    &["telemetry"],
    &["onboarding"],
    &["openai"],
    &["codex"],
    &["claude"],
];

#[derive(Clone, Copy)]
struct ScreenLoad {
    label: &'static str,
    grade_level: f64,
    options: u32,
    jargon_per_100w: f64,
    new_concepts: u32,
    questions: u32,
    negations: u32,
}

/// Tunable Tier 6 weights for the meta sensitivity analysis. Thresholds are the
/// "comfortable" ceilings; only the excess past them is penalized.
#[derive(Clone, Copy)]
struct Tier6Weights {
    grade_budget: f64,
    per_excess_grade: f64,
    option_budget: u32,
    per_excess_option: f64,
    per_jargon_per_100w: f64,
    concept_budget: u32,
    per_excess_concept: f64,
    per_question_over_one: f64,
    per_negation: f64,
}

impl Default for Tier6Weights {
    fn default() -> Self {
        Self {
            // Grade 9 is a reasonable ceiling for setup copy.
            grade_budget: 9.0,
            per_excess_grade: 4.0,
            // Two options (Yes/No) is fine; more starts to tax the user.
            option_budget: 2,
            per_excess_option: 6.0,
            per_jargon_per_100w: 1.5,
            // A screen can name a few concepts before it feels dense.
            concept_budget: 3,
            per_excess_concept: 5.0,
            // One question per screen is ideal; extra questions compound load.
            per_question_over_one: 8.0,
            per_negation: 4.0,
        }
    }
}

// ---------------------------------------------------------------------------
// Tier 7: clarity & guidance, measured from the REAL rendered body prose. Where
// Tier 6 asks "is this screen heavy?", Tier 7 asks "does this screen guide the
// user?":
//
//   * single_primary_action - exactly one primary call-to-action / question, so
//     the user is never split between competing asks.
//   * action_verb_clarity   - instruction lines start with an imperative verb
//     ("Press", "Type", "Choose"), not a vague noun phrase.
//   * next_step_visibility  - the screen tells the user what happens next
//     (an outcome/transition is described).
//   * expectation_setting   - a multi-step context states the scope up front
//     ("We found 2 existing logins" / "Login 1 of 2").
// ---------------------------------------------------------------------------

/// Imperative verbs an instruction line may open with. Kept explicit so the
/// check is reviewable and stable.
const ACTION_VERBS: &[&str] = &[
    "press", "type", "choose", "select", "log", "import", "continue", "pick",
    "run", "opt", "enter", "resume", "open",
];

/// Phrases that describe what happens next (an outcome / transition).
const NEXT_STEP_CUES: &[&str] = &[
    "to choose", "to skip", "to get started", "opens", "auto-selects",
    "automatically", "to choose a provider", "anytime", "resume",
    // The import screen labels its section and lists the logins to import.
    "to import", "import:",
];

#[derive(Clone, Copy)]
struct ScreenClarity {
    label: &'static str,
    /// Number of primary asks (a "?" question, or an imperative instruction
    /// line). Ideal is exactly 1.
    primary_actions: u32,
    /// Every instruction line opens with an imperative verb.
    verbs_lead_instructions: bool,
    /// The screen describes what happens next.
    next_step_visible: bool,
    /// A multi-step context sets scope up front (only required when multi-step).
    expectation_set: bool,
    /// Whether this screen is a multi-step context (drives expectation_set).
    is_multistep: bool,
}

#[derive(Clone, Copy)]
struct Tier7Weights {
    /// Penalty per primary ask beyond the first (competing CTAs).
    per_extra_action: f64,
    /// Penalty when a screen has zero clear ask (purely passive, ambiguous).
    no_action: f64,
    verb_unclear: f64,
    no_next_step: f64,
    no_expectation: f64,
}

impl Default for Tier7Weights {
    fn default() -> Self {
        Self {
            per_extra_action: 12.0,
            no_action: 8.0,
            verb_unclear: 12.0,
            no_next_step: 10.0,
            no_expectation: 15.0,
        }
    }
}

// ---------------------------------------------------------------------------
// Tier 8: reversibility & error handling. Behavioral signals derived by DRIVING
// the real app (not reading copy), so they describe what the state machine
// actually does when the user backs out, declines, or does nothing:
//
//   * back_navigation       - a declined choice still leaves a recovery route
//     (e.g. decline OpenAI -> /login is offered; decline all imports -> manual
//     provider picker), so a "no" is never a dead end.
//   * error_recovery_depth  - keystrokes from a failed/declined branch back to a
//     state where the user can authenticate (lower is better).
//   * repeated_prompt       - the same decision is not re-asked after it is
//     answered (no accidental loop in the real transitions).
//   * confirmation_for_destructive - no onboarding step performs an irreversible
//     action without an explicit choice (there are none today; verified).
//   * timeout_safety        - if the user does nothing, the DECISION_TIMEOUT
//     resolves to a recoverable phase rather than a data-losing terminal.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Tier8Metrics {
    /// A declined primary choice still offers a recovery route.
    back_navigation_ok: bool,
    /// Keystrokes from a declined branch back to an actionable login state.
    error_recovery_depth: u32,
    /// No decision is re-asked after being answered.
    no_repeated_prompt: bool,
    /// No irreversible action runs without an explicit user choice.
    no_unconfirmed_destructive: bool,
    /// A do-nothing timeout lands on a recoverable phase.
    timeout_safe: bool,
}

#[derive(Clone, Copy)]
struct Tier8Weights {
    no_back_nav: f64,
    per_recovery_keystroke: f64,
    repeated_prompt: f64,
    unconfirmed_destructive: f64,
    unsafe_timeout: f64,
}

impl Default for Tier8Weights {
    fn default() -> Self {
        Self {
            no_back_nav: 25.0,
            per_recovery_keystroke: 8.0,
            repeated_prompt: 25.0,
            unconfirmed_destructive: 40.0,
            unsafe_timeout: 30.0,
        }
    }
}

// ---------------------------------------------------------------------------
// Tier 9: timing & pacing. The real flow uses two timed auto-advance phases
// (the import walkthrough and the continue prompt) governed by DECISION_TIMEOUT,
// plus a transcript picker that intentionally does NOT auto-advance. We can't
// measure a real user's clock offline, but we CAN check that the timing the
// flow itself imposes is humane, using only constants + rendered copy:
//
//   * countdown_adequacy - every timed screen gives enough seconds to actually
//     read it. Budget = words / READING_WPS, with a small floor; we assert the
//     real DECISION_TIMEOUT covers the slowest screen with margin.
//   * forced_wait        - no phase blocks the user behind a mandatory delay
//     with no key to skip ahead. Every timed phase accepts an immediate commit
//     key (verified by driving the real handler), so the timeout is a ceiling,
//     not a floor.
//   * time_on_blocker    - the worst-case unattended dwell before the flow makes
//     progress on its own is bounded (<= DECISION_TIMEOUT); a do-nothing user is
//     never stuck forever on a decision.
// ---------------------------------------------------------------------------

/// Comfortable silent-reading speed, words per second (~250 wpm). Used only to
/// size the countdown budget; deliberately conservative (slow) so "adequate"
/// means adequate for a careful first-time reader.
const READING_WPS: f64 = 4.0;

#[derive(Clone, Copy)]
struct Tier9Metrics {
    /// Spare seconds on the tightest timed screen (timeout minus read budget).
    /// Negative means a screen could auto-advance before it can be read.
    countdown_slack_secs: f64,
    /// Every timed phase accepts an immediate-commit key (no forced wait).
    no_forced_wait: bool,
    /// Worst-case unattended dwell before the flow self-advances, in seconds.
    max_blocker_secs: u64,
}

#[derive(Clone, Copy)]
struct Tier9Weights {
    /// Penalty per second the tightest timed screen falls short of its read
    /// budget (only applies when slack is negative).
    per_second_short: f64,
    forced_wait: f64,
    /// Penalty per second the worst blocker exceeds a comfortable ceiling.
    blocker_ceiling_secs: u64,
    per_second_over_ceiling: f64,
}

impl Default for Tier9Weights {
    fn default() -> Self {
        Self {
            per_second_short: 4.0,
            forced_wait: 40.0,
            blocker_ceiling_secs: 90,
            per_second_over_ceiling: 1.0,
        }
    }
}

// ---------------------------------------------------------------------------
// Tier 10: accessibility & robustness. We can't run a real screen reader or
// measure contrast offline, but we CAN check three properties of the REAL
// rendered buffer that gate basic accessibility:
//
//   * no_unicode_dependence - the readable prose is plain ASCII, so the flow is
//     legible on a terminal/font without emoji or box-drawing glyphs. The logo
//     is decorative (already stripped by body_prose_lines); load-bearing copy
//     must not depend on a Unicode glyph.
//   * color_independence    - the selected option is distinguished by a NON-color
//     video attribute (REVERSED/BOLD/UNDERLINE), not hue alone, so it survives
//     monochrome terminals and color-blind users. Verified by diffing the real
//     buffer cells between the two highlight states.
//   * screen_reader_order   - reading order is logical top-to-bottom: the
//     explanatory prose precedes the action row on every interactive screen, so
//     a linear reader hears "what this is" before "what to press".
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Tier10Metrics {
    /// Max count of non-ASCII chars found in load-bearing prose on any screen
    /// (0 = fully legible without special glyphs).
    max_nonascii_prose_chars: u32,
    /// The selected option differs from the unselected one by a non-color video
    /// attribute on every interactive screen.
    color_independent_selection: bool,
    /// On every interactive screen the action/options row appears below the
    /// explanatory prose (logical linear reading order).
    logical_reading_order: bool,
}

#[derive(Clone, Copy)]
struct Tier10Weights {
    per_nonascii_prose_char: f64,
    color_dependent: f64,
    illogical_order: f64,
}

impl Default for Tier10Weights {
    fn default() -> Self {
        Self {
            per_nonascii_prose_char: 5.0,
            color_dependent: 40.0,
            illogical_order: 30.0,
        }
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n.saturating_sub(1)).collect::<String>() + "…"
    }
}

// ===========================================================================
// Tier M: meta-evaluation. Validates the SCORING SYSTEM itself (not the
// onboarding flow) along five properties:
//
//   1. Monotonicity   - making a flow/screen strictly worse never raises its
//                        score (and better never lowers it). Guards sign errors
//                        and direction.
//   2. Anchoring      - hand-built known-good / known-bad reference artifacts
//                        land in the right score bands. Gives the 0-100 scale
//                        meaning.
//   3. Discrimination - the good vs bad anchors are separated by a wide margin,
//                        so the metric actually distinguishes quality.
//   4. Robustness     - the RANKING of artifacts is stable when every weight is
//                        perturbed +/-50%. If the order is robust to the exact
//                        weights, hand-picking them is acceptable.
//   5. Signal liveness- every signal demonstrably moves the score: a pair of
//                        artifacts differing in exactly one signal must score
//                        differently. Catches dead/decorative signals.
//
// This sits ABOVE Tier 0: Tier 0 says "we measured the whole real flow"; Tier M
// says "the way we score that measurement is sane, discriminating, robust, and
// fully wired".
// ===========================================================================

/// Build a `PathMetrics` directly from signal values (for synthetic tests).
fn pm(keystrokes: u32, decisions: u32, screens: u32, reaches_ready: bool) -> PathMetrics {
    PathMetrics {
        keystrokes,
        decisions,
        screens,
        external_boundaries: 0,
        reaches_ready,
    }
}

/// Build a `ScreenMetrics` directly from signal values (for synthetic tests).
fn sm(
    word_count: u32,
    is_yesno: bool,
    keyhint_consistent: bool,
    has_escape_hatch: bool,
) -> ScreenMetrics {
    ScreenMetrics {
        label: "synthetic",
        line_count: word_count / 8 + 1,
        word_count,
        is_yesno,
        keyhint_consistent,
        has_escape_hatch,
    }
}

// ---- Properties 2 + 3: anchoring and discrimination ----

/// Deliberately awful vs deliberately lean reference artifacts.
fn anchor_paths() -> (PathMetrics, PathMetrics) {
    // Worst realistic onboarding: many keystrokes, several decisions, many
    // screens, never reaches ready.
    let bad = pm(6, 4, 6, false);
    // Ideal: land ready with zero friction.
    let good = pm(0, 0, 1, true);
    (good, bad)
}

fn anchor_screens() -> (ScreenMetrics, ScreenMetrics) {
    // Wall of text, inconsistent hint, dead-end.
    let bad = sm(220, true, false, false);
    // Lean, consistent, with an escape hatch.
    let good = sm(30, true, true, true);
    (good, bad)
}

// ---- Property 4: robustness / sensitivity ----

/// A tiny deterministic LCG so the sweep is reproducible without an RNG dep.
struct Lcg(u64);
impl Lcg {
    fn next_f64(&mut self) -> f64 {
        // Numerical Recipes constants.
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        // Top 53 bits -> [0,1).
        ((self.0 >> 11) as f64) / ((1u64 << 53) as f64)
    }
    /// Jitter factor in [1-amount, 1+amount].
    fn jitter(&mut self, amount: f64) -> f64 {
        1.0 + (self.next_f64() * 2.0 - 1.0) * amount
    }
}

fn jittered_tier1_weights(rng: &mut Lcg, amount: f64) -> Tier1Weights {
    let d = Tier1Weights::default();
    Tier1Weights {
        per_keystroke: d.per_keystroke * rng.jitter(amount),
        per_decision: d.per_decision * rng.jitter(amount),
        per_extra_screen: d.per_extra_screen * rng.jitter(amount),
        not_ready: d.not_ready * rng.jitter(amount),
    }
}

fn jittered_tier3_weights(rng: &mut Lcg, amount: f64) -> Tier3Weights {
    let d = Tier3Weights::default();
    Tier3Weights {
        // Budget jitters by +/- a few words (kept integer).
        word_budget: ((d.word_budget as f64) * rng.jitter(amount)).round() as u32,
        per_excess_word: d.per_excess_word * rng.jitter(amount),
        inconsistent_keyhint: d.inconsistent_keyhint * rng.jitter(amount),
        no_escape_hatch: d.no_escape_hatch * rng.jitter(amount),
    }
}

fn is_nondecreasing(xs: &[f64]) -> bool {
    xs.windows(2).all(|w| w[1] >= w[0] - 1e-9)
}

// ===========================================================================
// Signal Coverage system. Answers "did we capture all the signals that matter,
// and is every signal we claim to score actually wired in?"
//
// Completeness ("are there signals we never thought of?") is fundamentally
// unprovable by a test, so instead we make the KNOWN universe explicit and add
// tripwires that force new product surface into a conscious decision:
//
//   Layer A  Registry  - every candidate signal declared as Scored / Deferred /
//                        Rejected, each with a rationale. Turns silent omission
//                        into a reviewable choice.
//   Layer B  Metrics   - scored-coverage ratio, liveness binding (a Scored
//                        signal must move the score), mapping (a Scored signal
//                        must apply to a real screen/path).
//   Layer C  Probe     - scans the REAL rendered screens for feature classes
//                        (options, countdown, list, command). Any feature class
//                        present on screen must be owned by a registry signal,
//                        so a new on-screen dimension cannot appear unmeasured.
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SignalStatus {
    /// Wired into Tier 1 or Tier 3 today.
    Scored,
    /// Known to matter, deliberately not scored yet (with a reason).
    Deferred,
    /// Considered and intentionally excluded from scope (with a reason).
    Rejected,
}

/// A feature class that can be detected directly from a rendered screen. Used
/// by Layer C to verify every on-screen dimension is owned by a signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum FeatureClass {
    /// Yes/No or other selectable options are shown.
    InteractiveOptions,
    /// A countdown / numeric auto-advance is shown.
    Countdown,
    /// A numbered or multi-item list is shown.
    List,
    /// A typed command (e.g. "/login") is shown.
    Command,
    /// A free-text input / filter field is shown (e.g. the provider picker's
    /// type-to-filter box, or an API-key entry line).
    InputField,
    /// None of the above structural features (plain prose only).
    None,
}

struct SignalSpec {
    name: &'static str,
    status: SignalStatus,
    /// Which scoring field it feeds (for Scored) or why not (Deferred/Rejected).
    rationale: &'static str,
    /// The on-screen feature class this signal is responsible for measuring, if
    /// any. `None` means the signal is structural (counts) rather than tied to a
    /// visible feature class.
    owns_feature: FeatureClass,
}

#[path = "onboarding_eval/flow_fidelity.rs"]
mod flow_fidelity;

#[path = "onboarding_eval/score_properties.rs"]
mod score_properties;

#[path = "onboarding_eval/signal_coverage.rs"]
mod signal_coverage;

#[path = "onboarding_eval/path_metrics.rs"]
mod path_metrics;
use path_metrics::classify_phase_surface;
use path_metrics::all_onboarding_phases;
use path_metrics::entry_paths;
use path_metrics::path_metrics;
use path_metrics::tier1_path_score;
use path_metrics::tier1_path_score_w;
use path_metrics::phase_to_node;
use path_metrics::node_props;
use path_metrics::flow_edges;
use path_metrics::min_keystrokes_to;
use path_metrics::graph_is_acyclic;
use path_metrics::entry_node_for;
use path_metrics::tier5_metrics;
use path_metrics::tier5_score;
use path_metrics::tier5_score_w;

#[path = "onboarding_eval/screen_metrics.rs"]
mod screen_metrics;
use screen_metrics::body_prose_lines;
use screen_metrics::is_decorative_glyph;
use screen_metrics::strip_decorative_framing;
use screen_metrics::syllables;
use screen_metrics::screen_load;
use screen_metrics::tier6_screen_loads;
use screen_metrics::tier6_screen_score;
use screen_metrics::tier6_screen_score_w;
use screen_metrics::looks_like_instruction;
use screen_metrics::screen_clarity;
use screen_metrics::tier7_screen_clarities;
use screen_metrics::tier7_screen_score;
use screen_metrics::tier7_screen_score_w;
use screen_metrics::tier8_metrics;
use screen_metrics::tier8_score;
use screen_metrics::tier8_score_w;
use screen_metrics::tier9_metrics;
use screen_metrics::timed_phase_screens;
use screen_metrics::timed_phases_accept_immediate_commit;
use screen_metrics::tier9_score;
use screen_metrics::tier9_score_w;
use screen_metrics::tier10_metrics;
use screen_metrics::is_unicode_dependence_char;
use screen_metrics::selection_uses_noncolor_attribute;
use screen_metrics::action_row_follows_prose;
use screen_metrics::tier10_score;
use screen_metrics::tier10_score_w;

#[path = "onboarding_eval/signal_inventory.rs"]
mod signal_inventory;
use signal_inventory::signal_registry;
use signal_inventory::detect_feature_classes;
use signal_inventory::all_welcome_screen_texts;
use signal_inventory::all_probe_surface_texts;
use signal_inventory::render_login_picker_overlay_text;
