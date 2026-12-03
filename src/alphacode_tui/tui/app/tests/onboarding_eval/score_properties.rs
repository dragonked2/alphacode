//! Score properties regression scenarios.
use super::*;

// ---- Property 1: monotonicity ----

#[test]
fn meta_tier1_is_monotonic_in_each_signal() {
    let base = pm(1, 1, 2, true);
    let base_s = tier1_path_score(&base);
    // More keystrokes -> not higher.
    assert!(tier1_path_score(&pm(2, 1, 2, true)) <= base_s, "keystrokes");
    // More decisions -> not higher.
    assert!(tier1_path_score(&pm(1, 2, 2, true)) <= base_s, "decisions");
    // More screens -> not higher.
    assert!(tier1_path_score(&pm(1, 1, 3, true)) <= base_s, "screens");
    // Failing to reach ready -> not higher.
    assert!(tier1_path_score(&pm(1, 1, 2, false)) <= base_s, "ready");
    // The perfect path (0/0/1/ready) is the unique maximum.
    assert!(tier1_path_score(&pm(0, 0, 1, true)) >= base_s, "best is best");
}

#[test]
fn meta_tier3_is_monotonic_in_each_signal() {
    let base = sm(60, true, true, true);
    let base_s = tier3_screen_score(&base);
    // More words -> not higher.
    assert!(tier3_screen_score(&sm(120, true, true, true)) <= base_s, "words");
    // Inconsistent key hint -> not higher.
    assert!(
        tier3_screen_score(&sm(60, true, false, true)) <= base_s,
        "keyhint"
    );
    // Losing the escape hatch -> not higher.
    assert!(
        tier3_screen_score(&sm(60, true, true, false)) <= base_s,
        "escape"
    );
}

#[test]
fn meta_tier4_is_monotonic_in_each_signal() {
    let base = Tier4Metrics {
        terminology_consistent: true,
        progress_visible: true,
        default_safe: true,
        narrow_options_survive: true,
    };
    let base_s = tier4_score(&base);
    // Losing any content/robustness property -> never higher.
    assert!(tier4_score(&Tier4Metrics { terminology_consistent: false, ..base }) <= base_s, "terminology");
    assert!(tier4_score(&Tier4Metrics { progress_visible: false, ..base }) <= base_s, "progress");
    assert!(tier4_score(&Tier4Metrics { default_safe: false, ..base }) <= base_s, "default");
    assert!(tier4_score(&Tier4Metrics { narrow_options_survive: false, ..base }) <= base_s, "narrow");
    // All-good is the unique maximum.
    assert_eq!(base_s, 100.0, "all-good Tier 4 is perfect");
}

#[test]
fn meta_tier5_is_monotonic_in_each_signal() {
    let base = Tier5Metrics {
        excess_keystrokes: 0.0,
        first_input_latency: 0,
        irreducible_decisions: 1,
        dead_end_screens: 0,
        acyclic: true,
    };
    let base_s = tier5_score(&base);
    // Each worse value -> never higher.
    assert!(tier5_score(&Tier5Metrics { excess_keystrokes: 2.0, ..base }) <= base_s, "excess");
    assert!(tier5_score(&Tier5Metrics { first_input_latency: 2, ..base }) <= base_s, "latency");
    assert!(tier5_score(&Tier5Metrics { irreducible_decisions: 3, ..base }) <= base_s, "irreducible");
    assert!(tier5_score(&Tier5Metrics { dead_end_screens: 1, ..base }) <= base_s, "dead_end");
    assert!(tier5_score(&Tier5Metrics { acyclic: false, ..base }) <= base_s, "cycle");
}

#[test]
fn meta_tier6_is_monotonic_in_each_signal() {
    let base = ScreenLoad {
        label: "synthetic",
        grade_level: 12.0,
        options: 2,
        jargon_per_100w: 0.0,
        new_concepts: 3,
        questions: 1,
        negations: 0,
    };
    let base_s = tier6_screen_score(&base);
    assert!(tier6_screen_score(&ScreenLoad { grade_level: 16.0, ..base }) <= base_s, "grade");
    assert!(tier6_screen_score(&ScreenLoad { options: 5, ..base }) <= base_s, "options");
    assert!(tier6_screen_score(&ScreenLoad { jargon_per_100w: 20.0, ..base }) <= base_s, "jargon");
    assert!(tier6_screen_score(&ScreenLoad { new_concepts: 8, ..base }) <= base_s, "concepts");
    assert!(tier6_screen_score(&ScreenLoad { questions: 4, ..base }) <= base_s, "questions");
    assert!(tier6_screen_score(&ScreenLoad { negations: 3, ..base }) <= base_s, "negations");
}

#[test]
fn meta_tier7_is_monotonic_in_each_signal() {
    let base = ScreenClarity {
        label: "synthetic",
        primary_actions: 1,
        verbs_lead_instructions: true,
        next_step_visible: true,
        expectation_set: true,
        is_multistep: true,
    };
    let base_s = tier7_screen_score(&base);
    assert!(tier7_screen_score(&ScreenClarity { primary_actions: 4, ..base }) <= base_s, "actions");
    assert!(tier7_screen_score(&ScreenClarity { verbs_lead_instructions: false, ..base }) <= base_s, "verbs");
    assert!(tier7_screen_score(&ScreenClarity { next_step_visible: false, ..base }) <= base_s, "next");
    assert!(tier7_screen_score(&ScreenClarity { expectation_set: false, ..base }) <= base_s, "expect");
}

#[test]
fn meta_tier8_is_monotonic_in_each_signal() {
    let base = Tier8Metrics {
        back_navigation_ok: true,
        error_recovery_depth: 1,
        no_repeated_prompt: true,
        no_unconfirmed_destructive: true,
        timeout_safe: true,
    };
    let base_s = tier8_score(&base);
    assert!(tier8_score(&Tier8Metrics { back_navigation_ok: false, ..base }) <= base_s, "back-nav");
    assert!(tier8_score(&Tier8Metrics { error_recovery_depth: 5, ..base }) <= base_s, "recovery-depth");
    assert!(tier8_score(&Tier8Metrics { no_repeated_prompt: false, ..base }) <= base_s, "repeated");
    assert!(tier8_score(&Tier8Metrics { no_unconfirmed_destructive: false, ..base }) <= base_s, "destructive");
    assert!(tier8_score(&Tier8Metrics { timeout_safe: false, ..base }) <= base_s, "timeout");
}

#[test]
fn meta_tier9_is_monotonic_in_each_signal() {
    let base = Tier9Metrics {
        countdown_slack_secs: 10.0,
        no_forced_wait: true,
        max_blocker_secs: 60,
    };
    let base_s = tier9_score(&base);
    assert!(tier9_score(&Tier9Metrics { countdown_slack_secs: -10.0, ..base }) <= base_s, "countdown");
    assert!(tier9_score(&Tier9Metrics { no_forced_wait: false, ..base }) <= base_s, "forced-wait");
    assert!(tier9_score(&Tier9Metrics { max_blocker_secs: 300, ..base }) <= base_s, "blocker");
}

#[test]
fn meta_tier10_is_monotonic_in_each_signal() {
    let base = Tier10Metrics {
        max_nonascii_prose_chars: 0,
        color_independent_selection: true,
        logical_reading_order: true,
    };
    let base_s = tier10_score(&base);
    assert!(tier10_score(&Tier10Metrics { max_nonascii_prose_chars: 5, ..base }) <= base_s, "unicode");
    assert!(tier10_score(&Tier10Metrics { color_independent_selection: false, ..base }) <= base_s, "color");
    assert!(tier10_score(&Tier10Metrics { logical_reading_order: false, ..base }) <= base_s, "order");
}

#[test]
fn meta_anchors_land_in_expected_bands() {
    let (good_p, bad_p) = anchor_paths();
    let (good_s, bad_s) = anchor_screens();
    let gp = tier1_path_score(&good_p);
    let bp = tier1_path_score(&bad_p);
    let gs = tier3_screen_score(&good_s);
    let bs = tier3_screen_score(&bad_s);

    // Good anchors must score high; bad anchors must score low.
    assert!(gp >= 90.0, "good path anchor should be excellent, got {gp:.1}");
    assert!(bp <= 30.0, "bad path anchor should be poor, got {bp:.1}");
    assert!(gs >= 85.0, "good screen anchor should be excellent, got {gs:.1}");
    assert!(bs <= 30.0, "bad screen anchor should be poor, got {bs:.1}");
}

#[test]
fn meta_metric_discriminates_good_from_bad() {
    const MIN_SEPARATION: f64 = 40.0;
    let (good_p, bad_p) = anchor_paths();
    let (good_s, bad_s) = anchor_screens();
    let path_gap = tier1_path_score(&good_p) - tier1_path_score(&bad_p);
    let screen_gap = tier3_screen_score(&good_s) - tier3_screen_score(&bad_s);
    assert!(
        path_gap >= MIN_SEPARATION,
        "Tier 1 must separate good/bad by >= {MIN_SEPARATION}, got {path_gap:.1}"
    );
    assert!(
        screen_gap >= MIN_SEPARATION,
        "Tier 3 must separate good/bad by >= {MIN_SEPARATION}, got {screen_gap:.1}"
    );
}

#[test]
fn meta_ranking_is_robust_to_weight_perturbation() {
    const TRIALS: usize = 400;
    const JITTER: f64 = 0.5; // +/- 50%

    // Reference ladder of paths, strictly improving. Under ANY sane weights the
    // ranking (worst -> best) must be preserved.
    let path_ladder = [
        pm(6, 4, 6, false), // worst
        pm(3, 2, 3, false),
        pm(2, 1, 2, true),
        pm(1, 1, 2, true),
        pm(0, 0, 1, true), // best
    ];
    // Reference ladder of screens, strictly improving.
    let screen_ladder = [
        sm(220, true, false, false), // worst
        sm(140, true, false, true),
        sm(90, true, true, true),
        sm(60, true, true, true),
        sm(30, true, true, true), // best
    ];

    let mut rng = Lcg(0x9E3779B97F4A7C15);
    let mut path_violations = 0;
    let mut screen_violations = 0;
    for _ in 0..TRIALS {
        let w1 = jittered_tier1_weights(&mut rng, JITTER);
        let w3 = jittered_tier3_weights(&mut rng, JITTER);
        if !is_nondecreasing(&path_ladder.iter().map(|m| tier1_path_score_w(m, &w1)).collect::<Vec<_>>()) {
            path_violations += 1;
        }
        if !is_nondecreasing(&screen_ladder.iter().map(|m| tier3_screen_score_w(m, &w3)).collect::<Vec<_>>()) {
            screen_violations += 1;
        }
    }
    // The ordering must hold in EVERY trial: the ladders are separated enough
    // that no +/-50% weight change should reorder them.
    assert_eq!(
        path_violations, 0,
        "path ranking flipped in {path_violations}/{TRIALS} jittered-weight trials"
    );
    assert_eq!(
        screen_violations, 0,
        "screen ranking flipped in {screen_violations}/{TRIALS} jittered-weight trials"
    );
}

// ---- Property 5: signal liveness ----

#[test]
fn meta_every_signal_moves_the_score() {
    // Tier 1: each signal, toggled in isolation, must change the score.
    let base_p = pm(1, 1, 2, true);
    let base_ps = tier1_path_score(&base_p);
    assert_ne!(tier1_path_score(&pm(2, 1, 2, true)), base_ps, "keystroke signal is dead");
    assert_ne!(tier1_path_score(&pm(1, 2, 2, true)), base_ps, "decision signal is dead");
    assert_ne!(tier1_path_score(&pm(1, 1, 3, true)), base_ps, "screen signal is dead");
    assert_ne!(tier1_path_score(&pm(1, 1, 2, false)), base_ps, "ready signal is dead");

    // Tier 3: each signal, toggled in isolation, must change the score. Use a
    // base already over the word budget so the word signal is active.
    let base_s = sm(60, true, true, true);
    let base_ss = tier3_screen_score(&base_s);
    assert_ne!(tier3_screen_score(&sm(80, true, true, true)), base_ss, "word signal is dead");
    assert_ne!(tier3_screen_score(&sm(60, true, false, true)), base_ss, "keyhint signal is dead");
    assert_ne!(tier3_screen_score(&sm(60, true, true, false)), base_ss, "escape signal is dead");
}

// ---- The meta scorecard ----

#[test]
fn onboarding_meta_scorecard() {
    // Each property is a boolean; the meta-trust score is the fraction passing.
    // We re-run the property logic here (cheaply) so the scorecard prints a
    // single consolidated trust report. The dedicated #[test]s above are the
    // hard CI guards; this is the readable summary.
    let mut results: Vec<(&str, bool, &str)> = Vec::new();

    // 1. Monotonicity.
    let mono = {
        let p = pm(1, 1, 2, true);
        let ps = tier1_path_score(&p);
        let s = sm(60, true, true, true);
        let ss = tier3_screen_score(&s);
        tier1_path_score(&pm(2, 1, 2, true)) <= ps
            && tier1_path_score(&pm(1, 2, 2, true)) <= ps
            && tier1_path_score(&pm(1, 1, 3, true)) <= ps
            && tier1_path_score(&pm(1, 1, 2, false)) <= ps
            && tier3_screen_score(&sm(120, true, true, true)) <= ss
            && tier3_screen_score(&sm(60, true, false, true)) <= ss
            && tier3_screen_score(&sm(60, true, true, false)) <= ss
    };
    results.push(("monotonicity", mono, "worse never scores higher"));

    // 2. Anchoring.
    let (gp, bp) = anchor_paths();
    let (gs, bs) = anchor_screens();
    let gps = tier1_path_score(&gp);
    let bps = tier1_path_score(&bp);
    let gss = tier3_screen_score(&gs);
    let bss = tier3_screen_score(&bs);
    let anchoring = gps >= 90.0 && bps <= 30.0 && gss >= 85.0 && bss <= 30.0;
    results.push(("anchoring", anchoring, "known good/bad in right bands"));

    // 3. Discrimination.
    let path_gap = gps - bps;
    let screen_gap = gss - bss;
    let discrimination = path_gap >= 40.0 && screen_gap >= 40.0;
    results.push(("discrimination", discrimination, "good/bad separated >= 40"));

    // 4. Robustness (small sweep for the report; the #[test] runs the full one).
    let robustness = {
        let path_ladder = [pm(6, 4, 6, false), pm(2, 1, 2, true), pm(0, 0, 1, true)];
        let screen_ladder = [sm(220, true, false, false), sm(90, true, true, true), sm(30, true, true, true)];
        let mut rng = Lcg(0x1234_5678_9ABC_DEF0);
        let mut ok = true;
        for _ in 0..200 {
            let w1 = jittered_tier1_weights(&mut rng, 0.5);
            let w3 = jittered_tier3_weights(&mut rng, 0.5);
            if !is_nondecreasing(&path_ladder.iter().map(|m| tier1_path_score_w(m, &w1)).collect::<Vec<_>>())
                || !is_nondecreasing(&screen_ladder.iter().map(|m| tier3_screen_score_w(m, &w3)).collect::<Vec<_>>())
            {
                ok = false;
                break;
            }
        }
        ok
    };
    results.push(("robustness", robustness, "ranking stable under +/-50% weights"));

    // 5. Signal liveness.
    let liveness = {
        let p = tier1_path_score(&pm(1, 1, 2, true));
        let s = tier3_screen_score(&sm(60, true, true, true));
        tier1_path_score(&pm(2, 1, 2, true)) != p
            && tier1_path_score(&pm(1, 2, 2, true)) != p
            && tier1_path_score(&pm(1, 1, 3, true)) != p
            && tier1_path_score(&pm(1, 1, 2, false)) != p
            && tier3_screen_score(&sm(80, true, true, true)) != s
            && tier3_screen_score(&sm(60, true, false, true)) != s
            && tier3_screen_score(&sm(60, true, true, false)) != s
    };
    results.push(("signal liveness", liveness, "every signal moves the score"));

    let passed = results.iter().filter(|(_, ok, _)| *ok).count();
    let meta_trust = (passed as f64 / results.len() as f64) * 100.0;

    println!("\n============ META-EVALUATION (Tier M): is the scorer trustworthy? ============");
    println!("{:<16} {:>6}  guarantees", "property", "result");
    for (name, ok, desc) in &results {
        println!("{:<16} {:>6}  {}", name, if *ok { "PASS" } else { "FAIL" }, desc);
    }
    println!("--");
    println!("path good/bad anchors : {gps:.1} vs {bps:.1}  (gap {path_gap:.1})");
    println!("screen good/bad anchors: {gss:.1} vs {bss:.1}  (gap {screen_gap:.1})");
    println!("META-TRUST            : {meta_trust:.0} / 100 ({passed}/{} properties)", results.len());
    println!("=============================================================================\n");

    assert_eq!(
        passed,
        results.len(),
        "meta-evaluation found an untrustworthy property; see report above"
    );
}
