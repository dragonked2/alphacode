//! Depth tests for aggregation rules (top-N truncation/tie-breaks, streaks,
//! chronotype/archetype/badge thresholds, power score) and the markdown/SVG
//! renderers' formatting contracts.

use super::markdown::{hour_label_pub, human, sparkline};
use super::model::{ProductivityReport, SessionSummary, Tally};
use super::{render_markdown, render_svg, report_from_summaries};
use std::collections::BTreeMap;

fn summary() -> SessionSummary {
    SessionSummary {
        project: Some("alpha".to_string()),
        provider_key: Some("provider-a".to_string()),
        model: Some("model-a".to_string()),
        user_msgs: 1,
        assistant_msgs: 1,
        ..Default::default()
    }
}

fn with_tools(tools: &[(&str, u32)]) -> SessionSummary {
    let mut s = summary();
    s.tools = tools
        .iter()
        .map(|(name, count)| (name.to_string(), *count))
        .collect::<BTreeMap<_, _>>();
    s
}

fn with_dates(dates: &[&str]) -> SessionSummary {
    let mut s = summary();
    s.active_dates = dates.iter().map(|d| d.to_string()).collect();
    s
}

#[test]
fn empty_report_has_safe_defaults() {
    let r = report_from_summaries(vec![]);
    assert_eq!(r.total_sessions, 0);
    assert_eq!(r.total_messages, 0);
    assert_eq!(r.avg_session_msgs, 0.0);
    assert_eq!(r.active_days, 0);
    assert_eq!(r.span_days, 0);
    assert_eq!(r.current_streak, 0);
    assert_eq!(r.longest_streak, 0);
    assert_eq!(r.first_day, None);
    assert_eq!(r.busiest_day, None);
    assert_eq!(r.archetype, "The Conversationalist");
    // Peak hour defaults to 0, which reads as nocturnal.
    assert_eq!(r.peak_hour, 0);
    assert_eq!(r.chronotype, "Nocturnal Hacker");
    // Power score is a deterministic formula over the report; empty input
    // should still produce a stable, small score.
    assert!(
        r.power_score < 100,
        "unexpected power score: {}",
        r.power_score
    );
}

#[test]
fn token_image_and_char_totals_accumulate() {
    let mut a = summary();
    a.input_tokens = 100;
    a.output_tokens = 40;
    a.cache_read_tokens = 900;
    a.cache_creation_tokens = 25;
    a.images = 2;
    a.user_chars = 13;
    a.assistant_chars = 500;
    let mut b = summary();
    b.input_tokens = 50;
    b.output_tokens = 60;
    b.images = 1;
    b.user_chars = 0;
    b.assistant_chars = 250;
    let r = report_from_summaries(vec![a, b]);
    assert_eq!(r.input_tokens, 150);
    assert_eq!(r.output_tokens, 100);
    assert_eq!(r.cache_read_tokens, 900);
    assert_eq!(r.cache_creation_tokens, 25);
    assert_eq!(r.total_images, 3);
    assert_eq!(r.assistant_chars, 750);
    // Words are chars/5 rounded: 13/5 = 2.6 -> 3.
    assert_eq!(r.user_words, 3);

    let mut c = summary();
    c.user_chars = 12;
    assert_eq!(report_from_summaries(vec![c]).user_words, 2);
}

#[test]
fn session_message_average_and_longest() {
    let mut a = summary();
    a.user_msgs = 3;
    a.assistant_msgs = 4;
    let mut b = summary();
    b.user_msgs = 1;
    b.assistant_msgs = 0;
    let r = report_from_summaries(vec![a, b]);
    assert_eq!(r.total_messages, 8);
    assert_eq!(r.longest_session_msgs, 7);
    assert_eq!(r.avg_session_msgs, 4.0);

    let mut c = summary();
    c.user_msgs = 1;
    c.assistant_msgs = 0;
    let r = report_from_summaries(vec![c, summary()]);
    assert_eq!(r.avg_session_msgs, 1.5);
}

#[test]
fn top_lists_truncate_and_break_ties_alphabetically() {
    // 12 tools with distinct counts -> top 10, highest first.
    let tools: Vec<(String, u32)> = (0..12)
        .map(|i| (format!("tool-{i:02}"), (i + 1) as u32))
        .collect();
    let mut s = summary();
    s.tools = tools.into_iter().collect();
    let r = report_from_summaries(vec![s]);
    assert_eq!(r.top_tools.len(), 10);
    assert_eq!(r.top_tools[0].name, "tool-11");
    assert_eq!(r.top_tools[0].count, 12);
    assert_eq!(r.top_tools[9].name, "tool-02");

    // Equal counts sort by name so output is deterministic.
    let r = report_from_summaries(vec![with_tools(&[("zeta", 5), ("alpha", 5), ("mid", 5)])]);
    let names: Vec<&str> = r.top_tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["alpha", "mid", "zeta"]);

    // Projects cap at 8, models/providers at 6.
    let summaries: Vec<SessionSummary> = (0..10)
        .map(|i| {
            let mut s = summary();
            s.project = Some(format!("project-{i}"));
            s.model = Some(format!("model-{i}"));
            s.provider_key = Some(format!("provider-{i}"));
            s
        })
        .collect();
    let r = report_from_summaries(summaries);
    assert_eq!(r.top_projects.len(), 8);
    assert_eq!(r.top_models.len(), 6);
    assert_eq!(r.top_providers.len(), 6);
    assert_eq!(r.distinct_projects, 10);
}

#[test]
fn model_and_provider_weights_use_message_count_with_floor() {
    let mut busy = summary();
    busy.user_msgs = 6;
    busy.assistant_msgs = 4;
    let mut idle = summary();
    idle.user_msgs = 0;
    idle.assistant_msgs = 0;
    idle.model = Some("model-b".to_string());
    idle.provider_key = Some("provider-b".to_string());
    let r = report_from_summaries(vec![busy, idle]);
    assert_eq!(r.top_models[0].name, "model-a");
    assert_eq!(r.top_models[0].count, 10);
    // A zero-message session still contributes one unit of weight.
    assert_eq!(r.top_models[1].count, 1);
    assert_eq!(r.top_providers[1].count, 1);
}

#[test]
fn empty_and_synthetic_identities_are_excluded() {
    let mut s = summary();
    s.project = Some(String::new());
    s.model = Some("<synthetic>".to_string());
    s.provider_key = Some(String::new());
    let r = report_from_summaries(vec![s]);
    assert_eq!(r.distinct_projects, 0);
    assert!(r.top_projects.is_empty());
    assert!(r.top_models.is_empty());
    assert!(r.top_providers.is_empty());

    let mut s = summary();
    s.project = None;
    s.model = None;
    s.provider_key = None;
    let r = report_from_summaries(vec![s]);
    assert_eq!(r.distinct_projects, 0);
    assert!(r.top_models.is_empty());
}

#[test]
fn tool_buckets_cover_every_alias() {
    let r = report_from_summaries(vec![with_tools(&[
        ("edit", 1),
        ("write", 2),
        ("multiedit", 3),
        ("apply_patch", 4),
        ("bash", 5),
        ("grep", 6),
        ("alphagrep", 7),
        ("glob", 8),
        ("browser", 9),
        ("websearch", 10),
        ("webfetch", 11),
        ("read", 100),
    ])]);
    assert_eq!(r.code_edits, 10);
    assert_eq!(r.commands_run, 5);
    assert_eq!(r.searches, 21);
    assert_eq!(r.web_actions, 30);
    // Unbucketed tools still count toward the total.
    assert_eq!(r.total_tool_calls, 166);
}

#[test]
fn active_dates_dedup_across_sessions() {
    let a = with_dates(&["2026-06-02", "2026-06-01"]);
    let b = with_dates(&["2026-06-02", "2026-06-03"]);
    let r = report_from_summaries(vec![a, b]);
    assert_eq!(r.active_days, 3);
    assert_eq!(r.first_day.as_deref(), Some("2026-06-01"));
    assert_eq!(r.last_day.as_deref(), Some("2026-06-03"));
    assert_eq!(r.span_days, 3);
    assert_eq!(r.longest_streak, 3);
}

#[test]
fn span_crosses_month_and_year_boundaries() {
    let r = report_from_summaries(vec![with_dates(&["2025-12-31", "2026-01-02"])]);
    assert_eq!(r.span_days, 3);
    assert_eq!(r.active_days, 2);
    assert_eq!(r.longest_streak, 1);
    // Old dates are not a current streak.
    assert_eq!(r.current_streak, 0);
}

#[test]
fn streaks_handle_gaps_and_unsorted_input() {
    let r = report_from_summaries(vec![with_dates(&[
        "2026-03-10",
        "2026-03-01",
        "2026-03-03",
        "2026-03-02",
        "2026-03-11",
        "2026-03-12",
    ])]);
    assert_eq!(r.longest_streak, 3);
    assert_eq!(r.active_days, 6);
}

#[test]
fn current_streak_counts_back_from_today_or_yesterday() {
    let today = chrono::Local::now().date_naive();
    let fmt = |d: chrono::NaiveDate| d.format("%Y-%m-%d").to_string();
    let dates = vec![
        fmt(today - chrono::Duration::days(4)),
        fmt(today - chrono::Duration::days(2)),
        fmt(today - chrono::Duration::days(1)),
        fmt(today),
    ];
    let mut s = summary();
    s.active_dates = dates;
    let r = report_from_summaries(vec![s]);
    assert_eq!(r.current_streak, 3);
    assert_eq!(r.longest_streak, 3);

    // Ending yesterday still counts as current.
    let mut s = summary();
    s.active_dates = vec![
        fmt(today - chrono::Duration::days(2)),
        fmt(today - chrono::Duration::days(1)),
    ];
    assert_eq!(report_from_summaries(vec![s]).current_streak, 2);

    // Ending two days ago does not.
    let mut s = summary();
    s.active_dates = vec![fmt(today - chrono::Duration::days(2))];
    let r = report_from_summaries(vec![s]);
    assert_eq!(r.current_streak, 0);
    assert_eq!(r.longest_streak, 1);
}

#[test]
fn invalid_date_strings_count_but_do_not_form_streaks() {
    let r = report_from_summaries(vec![with_dates(&["not-a-date", "2026-13-40"])]);
    assert_eq!(r.active_days, 2);
    assert_eq!(r.span_days, 0);
    assert_eq!(r.longest_streak, 0);
    assert_eq!(r.current_streak, 0);
    // Lexical first/last still reported.
    assert_eq!(r.first_day.as_deref(), Some("2026-13-40"));
    assert_eq!(r.last_day.as_deref(), Some("not-a-date"));
}

#[test]
fn busiest_day_weights_by_messages_and_breaks_ties_to_earliest() {
    let mut a = with_dates(&["2026-06-01"]);
    a.user_msgs = 5;
    a.assistant_msgs = 5;
    let mut b = with_dates(&["2026-06-02"]);
    b.user_msgs = 1;
    b.assistant_msgs = 1;
    let r = report_from_summaries(vec![a, b]);
    let busy = r.busiest_day.expect("busiest day");
    assert_eq!(busy.name, "2026-06-01");
    assert_eq!(busy.count, 10);

    // Equal weight: the earlier date wins deterministically.
    let a = with_dates(&["2026-06-02"]);
    let b = with_dates(&["2026-06-01"]);
    let r = report_from_summaries(vec![a, b]);
    assert_eq!(r.busiest_day.expect("busiest").name, "2026-06-01");
}

#[test]
fn histograms_sum_and_peak_tie_goes_to_later_hour() {
    let mut a = summary();
    a.hour_hist[9] = 5;
    a.hour_hist[21] = 5;
    a.weekday_hist[0] = 3;
    let mut b = summary();
    b.hour_hist[9] = 0;
    b.weekday_hist[0] = 4;
    b.weekday_hist[6] = 1;
    let r = report_from_summaries(vec![a, b]);
    assert_eq!(r.hour_hist[9], 5);
    assert_eq!(r.weekday_hist[0], 7);
    assert_eq!(r.weekday_hist[6], 1);
    // max_by_key returns the last maximum on ties.
    assert_eq!(r.peak_hour, 21);
    assert_eq!(r.chronotype, "Night Owl");
}

#[test]
fn chronotype_covers_every_hour_band() {
    let cases = [
        (0u8, "Nocturnal Hacker"),
        (4, "Nocturnal Hacker"),
        (5, "Early Bird"),
        (8, "Early Bird"),
        (9, "Morning Person"),
        (11, "Morning Person"),
        (12, "Afternoon Operator"),
        (16, "Afternoon Operator"),
        (17, "Evening Builder"),
        (20, "Evening Builder"),
        (21, "Night Owl"),
        (23, "Night Owl"),
    ];
    for (hour, expected) in cases {
        let mut s = summary();
        s.hour_hist[hour as usize] = 1;
        let r = report_from_summaries(vec![s]);
        assert_eq!(r.peak_hour, hour);
        assert_eq!(r.chronotype, expected, "hour {hour}");
    }
}

#[test]
fn archetype_follows_dominant_activity_ratio() {
    let archetype_for = |tools: &[(&str, u32)]| {
        let mut s = with_tools(tools);
        s.user_msgs = 10;
        report_from_summaries(vec![s]).archetype
    };
    assert_eq!(archetype_for(&[("edit", 20)]), "The Shipper");
    assert_eq!(archetype_for(&[("bash", 20)]), "The Operator");
    assert_eq!(archetype_for(&[("grep", 20)]), "The Explorer");
    // Web actions are weighted 3x, so 7 web calls beat 20 edits per prompt.
    assert_eq!(
        archetype_for(&[("edit", 20), ("browser", 7)]),
        "The Researcher"
    );
    assert_eq!(archetype_for(&[("read", 50)]), "The Conversationalist");
    assert_eq!(archetype_for(&[]), "The Conversationalist");
    // Exact ratio tie keeps the earlier candidate (stable sort).
    assert_eq!(archetype_for(&[("edit", 10), ("bash", 10)]), "The Shipper");
}

#[test]
fn badges_trigger_at_thresholds_not_below() {
    // 7-day streak badge.
    let week: Vec<String> = (1..=7).map(|d| format!("2026-04-{d:02}")).collect();
    let mut s = summary();
    s.active_dates = week;
    let r = report_from_summaries(vec![s]);
    assert!(
        r.badges.iter().any(|b| b.contains("7-day streak")),
        "{:?}",
        r.badges
    );

    let six: Vec<String> = (1..=6).map(|d| format!("2026-04-{d:02}")).collect();
    let mut s = summary();
    s.active_dates = six;
    let r = report_from_summaries(vec![s]);
    assert!(
        !r.badges.iter().any(|b| b.contains("streak")),
        "{:?}",
        r.badges
    );

    // 10 projects / 1000 edits / 10M output tokens.
    let summaries: Vec<SessionSummary> = (0..10)
        .map(|i| {
            let mut s = with_tools(&[("edit", 100)]);
            s.project = Some(format!("project-{i}"));
            s.output_tokens = 1_000_000;
            s.hour_hist[12] = 1;
            s
        })
        .collect();
    let r = report_from_summaries(summaries);
    assert!(
        r.badges.iter().any(|b| b.contains("10 projects")),
        "{:?}",
        r.badges
    );
    assert!(
        r.badges.iter().any(|b| b.contains("1000 code edits")),
        "{:?}",
        r.badges
    );
    assert!(
        r.badges.iter().any(|b| b.contains("10M+ tokens")),
        "{:?}",
        r.badges
    );
    // Peak at noon: no night-owl badge.
    assert!(
        !r.badges.iter().any(|b| b.contains("Night owl")),
        "{:?}",
        r.badges
    );
}

#[test]
fn weekend_badge_needs_more_than_thirty_percent() {
    let mut s = summary();
    s.hour_hist[12] = 1;
    s.weekday_hist = [7, 0, 0, 0, 0, 2, 1]; // 3/10 weekend = exactly 30%
    let r = report_from_summaries(vec![s.clone()]);
    assert!(
        !r.badges.iter().any(|b| b.contains("Weekend")),
        "exactly 30% must not badge: {:?}",
        r.badges
    );
    s.weekday_hist = [6, 0, 0, 0, 0, 3, 1]; // 4/10 = 40%
    let r = report_from_summaries(vec![s]);
    assert!(
        r.badges.iter().any(|b| b.contains("Weekend warrior")),
        "{:?}",
        r.badges
    );
}

#[test]
fn night_owl_badge_hour_boundaries() {
    for (hour, expected) in [
        (4usize, true),
        (5, false),
        (21, false),
        (22, true),
        (23, true),
    ] {
        let mut s = summary();
        s.hour_hist[hour] = 1;
        let r = report_from_summaries(vec![s]);
        assert_eq!(
            r.badges.iter().any(|b| b.contains("Night owl")),
            expected,
            "hour {hour}: {:?}",
            r.badges
        );
    }
}

#[test]
fn power_score_matches_the_weighted_formula() {
    let mut s = with_tools(&[("edit", 10), ("read", 5)]);
    s.user_msgs = 4;
    s.output_tokens = 2500;
    s.active_dates = vec!["2026-06-01".to_string(), "2026-06-02".to_string()];
    let r = report_from_summaries(vec![s]);
    // tools 15*1 + edits 10*4 + prompts 4*2 + days 2*25 + streak 2*15
    // + projects 1*10 + tokens 2500/1000 = 15+40+8+50+30+10+2.5 = 155.5 -> 156
    assert_eq!(r.power_score, 156);
}

#[test]
fn human_number_formatting_boundaries() {
    assert_eq!(human(0), "0");
    assert_eq!(human(999), "999");
    assert_eq!(human(1_000), "1.0K");
    assert_eq!(human(1_500), "1.5K");
    assert_eq!(human(999_499), "999.5K");
    assert_eq!(human(1_000_000), "1.0M");
    assert_eq!(human(2_500_000), "2.5M");
    assert_eq!(human(1_000_000_000), "1.0B");
    assert_eq!(human(3_200_000_000), "3.2B");
}

#[test]
fn hour_labels_use_twelve_hour_clock() {
    assert_eq!(hour_label_pub(0), "12am");
    assert_eq!(hour_label_pub(1), "1am");
    assert_eq!(hour_label_pub(11), "11am");
    assert_eq!(hour_label_pub(12), "12pm");
    assert_eq!(hour_label_pub(13), "1pm");
    assert_eq!(hour_label_pub(23), "11pm");
}

#[test]
fn sparkline_scales_blocks_and_blanks_zeroes() {
    assert_eq!(sparkline(&[0; 24]), "");
    let mut hist = [0u32; 24];
    hist[0] = 10;
    assert_eq!(sparkline(&hist), "█");
    // Half of max rounds to the middle block; slots are space-separated.
    hist[1] = 5;
    hist[2] = 1;
    let line = sparkline(&hist);
    let blocks: Vec<char> = line.chars().filter(|c| *c != ' ').collect();
    assert_eq!(blocks, ['█', '▅', '▂']);
}

#[test]
fn markdown_omits_empty_sections_and_lists_tops() {
    let empty = report_from_summaries(vec![]);
    let md = render_markdown(&empty);
    assert!(!md.contains("Top projects"), "{md}");
    assert!(!md.contains("Most-used tools"), "{md}");
    assert!(!md.contains("## 🤖 Models"), "{md}");
    assert!(!md.contains("Busiest day"), "{md}");
    assert!(md.contains("Daily rhythm"), "{md}");

    let mut s = with_tools(&[("read", 10), ("edit", 5)]);
    s.active_dates = vec!["2026-06-01".to_string()];
    let r = report_from_summaries(vec![s]);
    let md = render_markdown(&r);
    assert!(md.contains("1. **alpha** — 1 sessions"), "{md}");
    // Full bar for the top tool, half bar for the runner-up.
    assert!(md.contains(&"█".repeat(20)), "{md}");
    assert!(
        md.contains(&format!("{}{}", "█".repeat(10), "░".repeat(10))),
        "{md}"
    );
    assert!(md.contains("- model-a (2)"), "{md}");
    assert!(md.contains("Busiest day: **2026-06-01**"), "{md}");
}

#[test]
fn svg_escapes_user_text_and_clips_long_blurbs() {
    let mut r = ProductivityReport {
        archetype: "The <Tester> & Co".to_string(),
        archetype_blurb: "x".repeat(200),
        top_projects: vec![Tally {
            name: "a<b>&\"c\"".to_string(),
            count: 3,
        }],
        badges: vec!["🔥 7-day streak".to_string()],
        ..Default::default()
    };
    let svg = render_svg(&r);
    assert!(svg.starts_with("<svg"), "{svg}");
    assert!(svg.ends_with("</svg>"));
    assert!(svg.contains("The &lt;Tester&gt; &amp; Co"), "{svg}");
    assert!(!svg.contains("a<b>"), "project name must be escaped");
    assert!(svg.contains("a&lt;b&gt;&amp;&quot;c&quot;"), "{svg}");
    // Blurb clipped to 78 chars with an ellipsis, not dumped whole.
    assert!(!svg.contains(&"x".repeat(100)), "blurb must be clipped");
    assert!(svg.contains('…'));
    // Emoji are stripped from badge chips for font safety.
    assert!(svg.contains("7-day streak"), "{svg}");
    assert!(!svg.contains('🔥'), "{svg}");

    r.badges.clear();
    let svg = render_svg(&r);
    assert!(svg.contains("PRODUCTIVITY REPORT"));
}

#[test]
fn summary_and_report_serde_round_trip() {
    let mut s = with_tools(&[("read", 3), ("bash", 1)]);
    s.hour_hist[23] = 7;
    s.weekday_hist[6] = 2;
    s.active_dates = vec!["2026-06-01".to_string()];
    assert_eq!(s.total_tool_calls(), 4);
    let json = serde_json::to_string(&s).unwrap();
    let back: SessionSummary = serde_json::from_str(&json).unwrap();
    assert_eq!(back.tools.get("read"), Some(&3));
    assert_eq!(back.hour_hist[23], 7);
    assert_eq!(back.weekday_hist[6], 2);
    assert_eq!(back.active_dates, ["2026-06-01"]);

    let r = report_from_summaries(vec![s]);
    let json = serde_json::to_string(&r).unwrap();
    let back: ProductivityReport = serde_json::from_str(&json).unwrap();
    assert_eq!(back.total_sessions, 1);
    assert_eq!(back.top_tools[0].name, "read");
    assert_eq!(back.power_score, r.power_score);
}
