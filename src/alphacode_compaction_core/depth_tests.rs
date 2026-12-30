//! Depth tests for compaction boundaries, token estimation, emergency
//! truncation, and the adaptive/topic/importance/quality heuristics.
//! Complements `tests.rs`.

use super::*;

fn msg(role: Role, text: &str) -> Message {
    Message {
        role,
        content: vec![ContentBlock::Text {
            text: text.to_string(),
            cache_control: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    }
}

fn user(text: &str) -> Message {
    msg(Role::User, text)
}

fn assistant(text: &str) -> Message {
    msg(Role::Assistant, text)
}

fn tool_use(id: &str, name: &str) -> Message {
    Message {
        role: Role::Assistant,
        content: vec![ContentBlock::ToolUse {
            id: id.to_string(),
            name: name.to_string(),
            input: serde_json::json!({"path": "src/lib.rs"}),
            thought_signature: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    }
}

fn tool_result(id: &str, content: &str, is_error: Option<bool>) -> Message {
    Message {
        role: Role::User,
        content: vec![ContentBlock::ToolResult {
            tool_use_id: id.to_string(),
            content: content.to_string(),
            is_error,
        }],
        timestamp: None,
        tool_duration_ms: None,
    }
}

fn summary(text: &str) -> Summary {
    Summary {
        text: text.to_string(),
        openai_encrypted_content: None,
        covers_up_to_turn: 3,
        original_turn_count: 9,
    }
}

#[test]
fn safe_cutoff_edge_positions_on_plain_history() {
    assert_eq!(safe_compaction_cutoff(&[], 0), 0);
    assert_eq!(safe_compaction_cutoff(&[], 10), 0);
    let history = vec![user("a"), assistant("b"), user("c")];
    assert_eq!(safe_compaction_cutoff(&history, 0), 0);
    assert_eq!(safe_compaction_cutoff(&history, 1), 1);
    assert_eq!(safe_compaction_cutoff(&history, 3), 3);
    // A cutoff past the end clamps instead of panicking.
    assert_eq!(safe_compaction_cutoff(&history, usize::MAX), 3);
}

#[test]
fn safe_cutoff_keeps_recent_tail_when_pair_straddles_boundary() {
    // Simulate "keep the most recent turns": the naive boundary lands
    // between a tool call and its result, so the cutoff must retreat to
    // keep the pair together in the retained tail.
    let mut history: Vec<Message> = (0..30).map(|i| user(&format!("turn {i}"))).collect();
    history.push(tool_use("call-1", "read"));
    history.push(tool_result("call-1", "body", None));
    history.push(user("latest"));
    let naive = history.len() - 2; // keeps result + latest, orphans the result
    let safe = safe_compaction_cutoff(&history, naive);
    assert_eq!(safe, history.len() - 3);
    // The retained tail now starts with the tool call itself.
    assert!(matches!(
        history[safe].content[0],
        ContentBlock::ToolUse { .. }
    ));
}

#[test]
fn safe_cutoff_pair_entirely_on_either_side_needs_no_retreat() {
    let history = vec![
        tool_use("c1", "read"),
        tool_result("c1", "ok", None),
        user("next"),
        tool_use("c2", "grep"),
        tool_result("c2", "hits", None),
    ];
    // Pair fully compacted away.
    assert_eq!(safe_compaction_cutoff(&history, 2), 2);
    // Pair fully retained.
    assert_eq!(safe_compaction_cutoff(&history, 3), 3);
    // Everything compacted.
    assert_eq!(safe_compaction_cutoff(&history, 5), 5);
}

#[test]
fn safe_cutoff_multiple_orphans_retreat_to_earliest_needed_call() {
    let history = vec![
        user("start"),
        tool_use("early", "read"),
        user("middle"),
        tool_use("late", "grep"),
        user("filler"),
        tool_result("late", "hits", None),
        tool_result("early", "body", None),
    ];
    // Boundary before both results: both calls are needed, earliest wins.
    assert_eq!(safe_compaction_cutoff(&history, 5), 1);
    // Boundary that already retains the late call only needs the early one.
    assert_eq!(safe_compaction_cutoff(&history, 4), 1);
}

#[test]
fn safe_cutoff_unresolvable_orphan_disables_compaction() {
    let history = vec![
        user("a"),
        assistant("b"),
        tool_result("ghost", "result without a call", None),
    ];
    assert_eq!(safe_compaction_cutoff(&history, 2), 0);
    assert_eq!(safe_compaction_cutoff(&history, 1), 0);
}

#[test]
fn safe_cutoff_duplicate_tool_ids_and_multi_block_messages() {
    let multi = Message {
        role: Role::Assistant,
        content: vec![
            ContentBlock::Text {
                text: "calling two tools".into(),
                cache_control: None,
            },
            ContentBlock::ToolUse {
                id: "dup".into(),
                name: "read".into(),
                input: serde_json::json!({}),
                thought_signature: None,
            },
            ContentBlock::ToolUse {
                id: "other".into(),
                name: "grep".into(),
                input: serde_json::json!({}),
                thought_signature: None,
            },
        ],
        timestamp: None,
        tool_duration_ms: None,
    };
    let history = vec![
        user("a"),
        multi,
        tool_result("other", "hits", None),
        tool_result("dup", "body", None),
    ];
    assert_eq!(safe_compaction_cutoff(&history, 2), 1);
    assert_eq!(safe_compaction_cutoff(&history, 1), 1);
}

#[test]
fn safe_cutoff_huge_history_boundary_is_exact() {
    let mut history: Vec<Message> = (0..5_000).map(|i| user(&format!("m{i}"))).collect();
    history.push(tool_use("tail-call", "read"));
    history.push(tool_result("tail-call", "ok", None));
    assert_eq!(safe_compaction_cutoff(&history, 5_000), 5_000);
    assert_eq!(safe_compaction_cutoff(&history, 5_001), 5_000);
    assert_eq!(safe_compaction_cutoff(&history, 2_500), 2_500);
}

#[test]
fn token_estimate_is_monotone_in_chars_and_budget() {
    let mut previous = 0;
    for chars in [0, 1, 3, 4, 5, 100, 10_000, 1_000_000] {
        let estimate = estimate_compaction_tokens_from_chars(chars, DEFAULT_TOKEN_BUDGET);
        assert!(estimate >= previous, "{chars}: {estimate} < {previous}");
        previous = estimate;
    }
    let mut previous = 0;
    for budget in [0, 100, 1_000, 16_000, 72_000, 200_000, usize::MAX / 2] {
        let estimate = estimate_compaction_tokens_from_chars(40_000, budget);
        assert!(estimate >= previous, "budget {budget}");
        previous = estimate;
    }
    // Overhead is capped at the system reserve once the budget is large.
    assert_eq!(
        estimate_compaction_tokens_from_chars(0, usize::MAX / 2),
        SYSTEM_OVERHEAD_TOKENS
    );
    assert_eq!(estimate_compaction_tokens_from_chars(0, 0), 0);
    assert_eq!(estimate_compaction_tokens_from_chars(3, 0), 0);
    assert_eq!(estimate_compaction_tokens_from_chars(4, 0), 1);
}

#[test]
fn token_estimate_saturates_instead_of_overflowing() {
    let estimate = estimate_compaction_tokens_from_chars(usize::MAX, usize::MAX);
    assert_eq!(
        estimate,
        usize::MAX / CHARS_PER_TOKEN + SYSTEM_OVERHEAD_TOKENS
    );
    assert_eq!(
        estimate_compaction_tokens_from_chars_with_overhead(usize::MAX, usize::MAX),
        usize::MAX
    );
}

#[test]
fn summary_payload_prefers_encrypted_content_for_token_estimate() {
    let mut with_encrypted = summary(&"x".repeat(40_000));
    with_encrypted.openai_encrypted_content = Some("y".repeat(400));
    assert_eq!(summary_payload_char_count(&with_encrypted), 400);
    assert_eq!(estimate_compaction_tokens(Some(&with_encrypted), 0, 0), 100);
    let plain = summary(&"x".repeat(400));
    assert_eq!(summary_payload_char_count(&plain), 400);
    assert_eq!(estimate_compaction_tokens(None, 400, 0), 100);
    assert_eq!(estimate_compaction_tokens(Some(&plain), 400, 0), 200);
}

#[test]
fn content_char_count_charges_each_block_kind() {
    let blocks = vec![
        ContentBlock::Text {
            text: "12345".into(),
            cache_control: None,
        },
        ContentBlock::Reasoning { text: "abc".into() },
        ContentBlock::ReasoningTrace {
            text: "not replayed".into(),
        },
        ContentBlock::AnthropicThinking {
            thinking: "think".into(),
            signature: "sig".into(),
        },
        ContentBlock::OpenAIReasoning {
            id: "id".into(),
            summary: vec!["ab".into(), "cde".into()],
            encrypted_content: Some("enc!".into()),
            status: None,
        },
        ContentBlock::ToolResult {
            tool_use_id: "c".into(),
            content: "result".into(),
            is_error: None,
        },
        ContentBlock::OpenAICompaction {
            encrypted_content: "blob".into(),
        },
        ContentBlock::Unknown,
    ];
    // 5 + 3 + 0 + (5+3) + (2+5+4) + (6+20) + 4 + 0
    assert_eq!(content_char_count(&blocks), 57);
    assert_eq!(content_char_count(&[]), 0);
    let tool = tool_use("c", "read");
    let input = serde_json::json!({"path": "src/lib.rs"});
    assert_eq!(message_char_count(&tool), tool_input_bytes(&input) + 50);
}

#[test]
fn compacted_char_count_includes_prior_summary() {
    let history = vec![user("abcd"), assistant("ef")];
    assert_eq!(compacted_char_count(&history, None), 6);
    assert_eq!(compacted_char_count(&history, Some(&summary("xyz"))), 9);
    assert_eq!(compacted_char_count(&[], None), 0);
    assert_eq!(compacted_char_count(&[], Some(&summary(""))), 0);
}

#[test]
fn summary_char_limits_clamp_and_grow_monotonically() {
    assert_eq!(summary_char_limit(0), 800);
    assert_eq!(summary_char_limit(1_000), 800);
    assert_eq!(summary_char_limit(100_000), SUMMARY_MAX_CHARS);
    assert_eq!(summary_char_limit(usize::MAX), SUMMARY_MAX_CHARS);
    let mut previous = 0;
    for window in [0, 10_000, 20_000, 30_000, 45_000, 100_000] {
        let limit = summary_char_limit(window);
        assert!(limit >= previous && (800..=SUMMARY_MAX_CHARS).contains(&limit));
        previous = limit;
    }

    let mut previous = 0;
    for compacted in [1_000, 10_000, 100_000, 1_000_000, 100_000_000] {
        let limit = summary_char_limit_for(200_000, compacted);
        assert!(limit >= previous, "compacted {compacted}");
        assert!(limit >= 800);
        assert!(limit <= SUMMARY_HARD_MAX_CHARS);
        previous = limit;
    }
    // For any substantial fold the summary is at most a quarter of the input.
    for compacted in [3_200, 10_000, 1_000_000] {
        assert!(summary_char_limit_for(200_000, compacted) <= compacted / 4);
    }
}

#[test]
fn summary_prompt_budget_substitution_replaces_every_placeholder() {
    assert_eq!(
        summary_prompt_with_budget("cap {summary_char_budget} of {summary_char_budget}", 42),
        "cap 42 of 42"
    );
    assert_eq!(
        summary_prompt_with_budget("no placeholder", 42),
        "no placeholder"
    );
    assert!(!summary_prompt_with_budget(SUMMARY_PROMPT, 1_800).contains("{summary_char_budget}"));
    assert!(
        !summary_prompt_with_budget(TOPIC_AWARE_SUMMARY_PROMPT, 1_800)
            .contains("{summary_char_budget}")
    );
}

#[test]
fn compact_generated_summary_normalizes_without_truncating_short_text() {
    assert_eq!(compact_generated_summary("", 100), "");
    assert_eq!(compact_generated_summary("anything", 0), "");
    let messy = "\n\nfirst line  \n\n\nsecond line\nfirst line\n\nthird\n\n";
    assert_eq!(
        compact_generated_summary(messy, 10_000),
        "first line\n\nsecond line\nthird"
    );
    // Exact-fit text is returned untouched.
    assert_eq!(compact_generated_summary("12345", 5), "12345");
}

#[test]
fn compact_generated_summary_bounds_huge_and_unicode_input() {
    let huge_line = "x".repeat(100_000);
    let out = compact_generated_summary(&huge_line, 500);
    assert_eq!(out.len(), 500);

    let unicode = "日本語の要約です。".repeat(2_000);
    for cap in [1, 2, 3, 17, 100, 999] {
        let out = compact_generated_summary(&unicode, cap);
        assert!(out.len() <= cap, "cap {cap}: {} bytes", out.len());
        assert!(std::str::from_utf8(out.as_bytes()).is_ok());
    }

    let many_lines: String = (0..2_000)
        .map(|i| format!("line {i} with some prose\n"))
        .collect();
    let out = compact_generated_summary(&many_lines, 1_000);
    assert!(out.len() <= 1_000);
    assert!(out.contains("[summary middle omitted]"), "{out}");
    assert!(out.contains("line 0"), "head retained: {out}");
}

#[test]
fn compact_generated_summary_is_idempotent_at_cap() {
    let text: String = (0..500)
        .map(|i| format!("- fact {i} about the investigation\n"))
        .collect();
    let once = compact_generated_summary(&text, 800);
    let twice = compact_generated_summary(&once, 800);
    assert!(once.len() <= 800);
    assert_eq!(once, twice);
}

#[test]
fn compacted_summary_block_carries_text_and_language_reminder() {
    let block = compacted_summary_text_block("the summary body");
    assert!(block.starts_with("## Previous Conversation Summary\n\nthe summary body"));
    assert!(block.contains("same language"));
    assert!(block.ends_with("\n\n"));
}

#[test]
fn compaction_prompt_empty_and_summary_only_histories() {
    let prompt = build_compaction_prompt(&[], None, 100_000);
    assert!(prompt.contains("Summarize this conversation"), "{prompt}");
    assert!(!prompt.contains("{summary_char_budget}"));

    let prompt = build_compaction_prompt(&[], Some(&summary("earlier findings")), 100_000);
    assert!(prompt.contains("## Previous Summary"), "{prompt}");
    assert!(prompt.contains("earlier findings"));
    assert!(prompt.contains("## New Conversation"));
}

#[test]
fn compaction_prompt_never_exceeds_any_budget() {
    let history: Vec<Message> = (0..200)
        .map(|i| user(&format!("message {i} {}", "padding ".repeat(50))))
        .collect();
    for budget in [0, 1, 10, 100, 1_000, 5_000, 20_000] {
        let prompt = build_compaction_prompt(&history, Some(&summary("prior")), budget);
        assert!(
            prompt.len() <= budget,
            "budget {budget}: prompt {} bytes",
            prompt.len()
        );
    }
    // Unicode content respects the byte ceiling too.
    let unicode = vec![user(&"日本語".repeat(5_000))];
    for budget in [7, 101, 3_333] {
        let prompt = build_compaction_prompt(&unicode, None, budget);
        assert!(prompt.len() <= budget, "budget {budget}");
    }
}

#[test]
fn compaction_prompt_topic_and_adaptive_context_switches() {
    let history = vec![user("alpha"), assistant("beta")];
    let insignificant = vec![TopicShift {
        message_index: 1,
        pre_shift_similarity: 0.9,
        post_shift_similarity: 0.9,
        shift_magnitude: 0.1,
        is_significant: false,
    }];
    let prompt =
        build_compaction_prompt_with_context(&history, None, 100_000, Some(&insignificant), None);
    assert!(
        prompt.contains("Summarize this conversation for continuing"),
        "{prompt}"
    );
    assert!(!prompt.contains("Topic Boundaries"));

    let significant = vec![TopicShift {
        message_index: 1,
        pre_shift_similarity: 0.1,
        post_shift_similarity: 0.1,
        shift_magnitude: 0.9,
        is_significant: true,
    }];
    let mut thresholds = AdaptiveThresholds::new();
    thresholds.is_complex_task = true;
    thresholds.task_complexity = 0.75;
    let prompt = build_compaction_prompt_with_context(
        &history,
        None,
        100_000,
        Some(&significant),
        Some(&thresholds),
    );
    assert!(prompt.contains("by distinct topics"), "{prompt}");
    assert!(prompt.contains("Topic 1 starts at message 1"));
    assert!(prompt.contains("Task Complexity: 75%"));

    // A non-complex adaptive state adds no complexity note.
    let calm = AdaptiveThresholds::new();
    let prompt = build_compaction_prompt_with_context(&history, None, 100_000, None, Some(&calm));
    assert!(!prompt.contains("Task Complexity"));
}

#[test]
fn conversation_text_renders_roles_tools_and_skips_reasoning() {
    let history = vec![
        user("please read it"),
        Message {
            role: Role::Assistant,
            content: vec![
                ContentBlock::Reasoning {
                    text: "secret reasoning".into(),
                },
                ContentBlock::ToolUse {
                    id: "c1".into(),
                    name: "edit".into(),
                    input: serde_json::json!({"filePath": "src/main.rs", "old_string": "a"}),
                    thought_signature: None,
                },
            ],
            timestamp: None,
            tool_duration_ms: None,
        },
        tool_result("c1", "edit applied", None),
        tool_result("c2", "it broke", Some(true)),
        Message {
            role: Role::Unknown,
            content: vec![
                ContentBlock::Image {
                    media_type: "image/png".into(),
                    data: "aGk=".into(),
                },
                ContentBlock::OpenAICompaction {
                    encrypted_content: "blob".into(),
                },
                ContentBlock::Unknown,
            ],
            timestamp: None,
            tool_duration_ms: None,
        },
    ];
    let text = build_compaction_conversation_text(&history, None);
    assert!(text.contains("**User:**\nplease read it"), "{text}");
    assert!(text.contains("[Tool: edit -> src/main.rs]"), "{text}");
    assert!(!text.contains("secret reasoning"), "{text}");
    assert!(text.contains("[Result: edit applied]"), "{text}");
    assert!(text.contains("[Tool error: it broke]"), "{text}");
    assert!(text.contains("**Unknown:**"), "{text}");
    assert!(text.contains("[Image]"), "{text}");
    assert!(text.contains("[OpenAI native compaction]"), "{text}");
    assert_eq!(build_compaction_conversation_text(&[], None), "");
}

#[test]
fn conversation_text_write_and_read_paths_use_file_path_key() {
    let write = Message {
        role: Role::Assistant,
        content: vec![ContentBlock::ToolUse {
            id: "c".into(),
            name: "write".into(),
            input: serde_json::json!({"file_path": "out.txt", "content": "body"}),
            thought_signature: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    };
    let text = build_compaction_conversation_text(&[write], None);
    assert!(text.contains("[Tool: write -> out.txt]"), "{text}");
    assert!(!text.contains("body"), "file body must not leak: {text}");

    // Without a path key the bounded input rendering is used instead.
    let bare = Message {
        role: Role::Assistant,
        content: vec![ContentBlock::ToolUse {
            id: "c".into(),
            name: "read".into(),
            input: serde_json::json!({"offset": 3}),
            thought_signature: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    };
    let text = build_compaction_conversation_text(&[bare], None);
    assert!(text.contains("[Tool: read - "), "{text}");
}

#[test]
fn truncate_and_tail_boundaries_are_utf8_safe() {
    assert_eq!(truncate_str_boundary("hello", 0), "");
    assert_eq!(truncate_str_boundary("hello", 5), "hello");
    assert_eq!(truncate_str_boundary("hello", 99), "hello");
    assert_eq!(truncate_str_boundary("a🦊b", 3), "a");
    assert_eq!(truncate_str_boundary("a🦊b", 5), "a🦊");
    assert_eq!(tail_str_boundary("hello", 0), "");
    assert_eq!(tail_str_boundary("hello", 5), "hello");
    assert_eq!(tail_str_boundary("hello", 99), "hello");
    assert_eq!(tail_str_boundary("a🦊b", 3), "b");
    assert_eq!(tail_str_boundary("a🦊b", 5), "🦊b");
    assert_eq!(tail_str_boundary("", 10), "");
}

#[test]
fn mean_embedding_edge_cases() {
    assert_eq!(mean_embedding(&[], 3), vec![0.0, 0.0, 0.0]);
    assert_eq!(mean_embedding(&[], 0), Vec::<f32>::new());
    let zero = vec![0.0, 0.0];
    assert_eq!(mean_embedding(&[&zero], 2), vec![0.0, 0.0]);
    // Opposite vectors cancel to the zero vector (no NaN from 0/0).
    let a = vec![1.0, 0.0];
    let b = vec![-1.0, 0.0];
    assert_eq!(mean_embedding(&[&a, &b], 2), vec![0.0, 0.0]);
    // Dimensions past `dim` are ignored; missing dimensions count as zero.
    let long = vec![3.0, 4.0, 100.0];
    let mean = mean_embedding(&[&long], 2);
    assert!((mean[0] - 0.6).abs() < 1e-6 && (mean[1] - 0.8).abs() < 1e-6);
    let short = vec![2.0];
    let mean = mean_embedding(&[&short], 3);
    assert_eq!(mean, vec![1.0, 0.0, 0.0]);
}

#[test]
fn semantic_text_excerpts_cap_and_join() {
    let long = "word ".repeat(200);
    let message = Message {
        role: Role::User,
        content: vec![
            ContentBlock::Text {
                text: long.clone(),
                cache_control: None,
            },
            ContentBlock::ToolResult {
                tool_use_id: "c".into(),
                content: "result body".into(),
                is_error: None,
            },
        ],
        timestamp: None,
        tool_duration_ms: None,
    };
    let semantic = semantic_message_text(&message);
    assert_eq!(semantic.chars().count(), EMBED_MAX_CHARS_PER_MSG);
    assert!(!semantic.contains("result body"));

    let goal = semantic_goal_text(&[message]);
    assert!(goal.contains("result body"), "{goal}");
    assert_eq!(semantic_goal_text(&[]), "");
    assert_eq!(semantic_message_text(&assistant("")), "");

    let mut target = String::new();
    push_semantic_excerpt(&mut target, "", 10);
    assert_eq!(target, "");
    push_semantic_excerpt(&mut target, "日本語タイトル", 3);
    assert_eq!(target, "日本語");
    push_semantic_excerpt(&mut target, "next", 10);
    assert_eq!(target, "日本語 next");
}

#[test]
fn semantic_cache_key_is_stable_and_discriminating() {
    assert_eq!(
        semantic_cache_key("same text"),
        semantic_cache_key("same text")
    );
    assert_ne!(
        semantic_cache_key("same text"),
        semantic_cache_key("same texu")
    );
    assert_ne!(semantic_cache_key(""), semantic_cache_key(" "));
}

#[test]
fn file_reference_detection_and_cleaning() {
    assert!(looks_like_file_reference("src/lib.rs"));
    assert!(looks_like_file_reference("./run.py"));
    assert!(looks_like_file_reference("config.toml"));
    assert!(!looks_like_file_reference("https://example.com/a.rs"));
    assert!(!looks_like_file_reference("plainword"));
    assert!(!looks_like_file_reference(".rs"));
    assert!(!looks_like_file_reference(&format!(
        "{}.rs",
        "x".repeat(200)
    )));
    assert_eq!(clean_file_reference("`src/lib.rs`,"), "src/lib.rs");
    assert_eq!(
        clean_file_reference("(src/my-file_v2.rs)"),
        "src/my-file_v2.rs"
    );
    assert_eq!(clean_file_reference("..."), "...");

    let mut mentions = Vec::new();
    extract_file_mentions(
        "edited src/lib.rs and tests/main.rs, see https://example.com/x.rs or notes.txt",
        &mut mentions,
    );
    assert_eq!(mentions, vec!["src/lib.rs", "tests/main.rs"]);
    extract_file_mentions("", &mut mentions);
    assert_eq!(mentions.len(), 2);
}

#[test]
fn emergency_truncate_tool_results_counts_and_thresholds() {
    let mut history = vec![
        tool_result("a", &"x".repeat(1_000), None),
        tool_result("b", "short", None),
        tool_result("c", &"y".repeat(100), Some(true)),
        user("plain text stays"),
    ];
    // Exactly at the cap is not truncated.
    assert_eq!(emergency_truncate_tool_results(&mut history, 100), 1);
    match &history[0].content[0] {
        ContentBlock::ToolResult { content, .. } => {
            assert!(content.len() <= 100);
            assert!(content.contains("1000 bytes before context recovery"));
        }
        other => panic!("{other:?}"),
    }
    match &history[2].content[0] {
        ContentBlock::ToolResult { content, .. } => assert_eq!(content.len(), 100),
        other => panic!("{other:?}"),
    }
    // A second pass is a no-op.
    assert_eq!(emergency_truncate_tool_results(&mut history, 100), 0);
    assert_eq!(emergency_truncate_tool_results(&mut [], 10), 0);
}

#[test]
fn emergency_truncated_result_preserves_head_and_tail() {
    let content = format!("HEAD{}TAIL", "m".repeat(10_000));
    let out = emergency_truncated_tool_result(&content, 400);
    assert!(out.len() <= 400);
    assert!(out.starts_with("HEAD"), "{out}");
    assert!(out.ends_with("TAIL"), "{out}");
    assert_eq!(emergency_truncated_tool_result("short", 400), "short");
    assert_eq!(emergency_truncated_tool_result("exact", 5), "exact");
    // Caps smaller than the marker still respect the ceiling.
    for cap in [0, 1, 5, 20] {
        assert!(emergency_truncated_tool_result(&content, cap).len() <= cap);
    }
    let unicode = "日本語".repeat(1_000);
    let out = emergency_truncated_tool_result(&unicode, 101);
    assert!(out.len() <= 101);
}

#[test]
fn emergency_truncate_large_payloads_handles_images_and_results() {
    let mut history = vec![
        Message {
            role: Role::User,
            content: vec![
                ContentBlock::Image {
                    media_type: "image/png".into(),
                    data: "A".repeat(5_000),
                },
                ContentBlock::Image {
                    media_type: "image/png".into(),
                    data: "small".into(),
                },
            ],
            timestamp: None,
            tool_duration_ms: None,
        },
        tool_result("c", &"z".repeat(5_000), None),
    ];
    assert_eq!(
        emergency_truncate_large_payloads(&mut history, 200, 1_024),
        2
    );
    match &history[0].content[0] {
        ContentBlock::Text { text, .. } => {
            assert!(text.contains("media_type=image/png"), "{text}");
            assert!(text.contains("original_base64_chars=5000"), "{text}");
        }
        other => panic!("{other:?}"),
    }
    // The small image is untouched.
    assert!(matches!(history[0].content[1], ContentBlock::Image { .. }));
    assert_eq!(
        emergency_truncate_large_payloads(&mut history, 200, 1_024),
        0
    );
}

#[test]
fn strip_large_images_respects_exact_budget_and_zero_target() {
    let image = |len: usize| Message {
        role: Role::User,
        content: vec![ContentBlock::Image {
            media_type: "image/jpeg".into(),
            data: "A".repeat(len),
        }],
        timestamp: None,
        tool_duration_ms: None,
    };
    let mut history = vec![image(100), image(100), image(100)];
    // Total equals the budget: nothing stripped.
    assert_eq!(emergency_strip_large_images(&mut history, 300), 0);
    // One byte under: only the oldest goes.
    assert_eq!(emergency_strip_large_images(&mut history, 299), 1);
    assert!(matches!(history[0].content[0], ContentBlock::Text { .. }));
    assert!(matches!(history[1].content[0], ContentBlock::Image { .. }));
    // Zero target strips everything that remains.
    assert_eq!(emergency_strip_large_images(&mut history, 0), 2);
    assert_eq!(emergency_strip_large_images(&mut [], 0), 0);

    // The contents-slice core works across multiple block vectors.
    let mut first = vec![ContentBlock::Image {
        media_type: "image/png".into(),
        data: "A".repeat(50),
    }];
    let mut second = vec![ContentBlock::Image {
        media_type: "image/png".into(),
        data: "B".repeat(50),
    }];
    let mut contents: Vec<&mut Vec<ContentBlock>> = vec![&mut first, &mut second];
    assert_eq!(strip_large_images_in_contents(&mut contents, 50), 1);
    assert!(matches!(first[0], ContentBlock::Text { .. }));
    assert!(matches!(second[0], ContentBlock::Image { .. }));
}

#[test]
fn payload_too_large_error_classification() {
    for error in [
        "HTTP 413 Payload Too Large",
        "413",
        "status: 413.",
        "request_too_large",
        "Request entity too large",
        "request exceeds the maximum size",
        "PAYLOAD TOO LARGE",
    ] {
        assert!(is_request_payload_too_large_error(error), "{error}");
    }
    for error in [
        "HTTP 4130 is not a status",
        "version 4131",
        "context length exceeded",
        "rate limited 429",
        "",
    ] {
        assert!(!is_request_payload_too_large_error(error), "{error}");
    }
}

#[test]
fn adaptive_thresholds_ring_buffer_and_extreme_usage() {
    let mut thresholds = AdaptiveThresholds::default();
    assert_eq!(thresholds.compaction_threshold, COMPACTION_THRESHOLD);
    assert_eq!(thresholds.recommended_recent_turns(), RECENT_TURNS_TO_KEEP);
    for i in 0..50 {
        thresholds.update(i as f32 / 50.0);
    }
    assert_eq!(thresholds.usage_history.len(), TOKEN_HISTORY_WINDOW);
    assert!(
        (ADAPTIVE_THRESHOLD_MIN..=ADAPTIVE_THRESHOLD_MAX)
            .contains(&thresholds.compaction_threshold)
    );
    assert!(thresholds.critical_threshold >= thresholds.compaction_threshold);
    assert!(thresholds.critical_threshold <= 0.98);

    thresholds.record_compaction();
    thresholds.record_compaction();
    assert_eq!(thresholds.compaction_count, 2);

    // Non-finite usage must not poison the thresholds with NaN.
    let mut weird = AdaptiveThresholds::new();
    weird.update(f32::NAN);
    weird.update(f32::INFINITY);
    weird.update(f32::NEG_INFINITY);
    assert!(weird.compaction_threshold.is_finite());
    assert!(weird.critical_threshold.is_finite());
}

#[test]
fn topic_detector_window_caps_and_identical_hashes_do_not_shift() {
    let mut detector = TopicDetector::default();
    assert_eq!(detector.topic_count(), 1);
    assert!(!detector.has_topic_shifts());
    assert!(detector.get_topic_shifts().is_empty());
    for _ in 0..50 {
        assert!(!detector.add_message(0xDEAD_BEEF));
    }
    assert_eq!(detector.recent_hashes.len(), EMBEDDING_HISTORY_WINDOW);
    assert_eq!(detector.topic_count(), 1);
}

#[test]
fn importance_scorer_caps_and_ranks() {
    let empty = ImportanceScorer::score_message(&assistant(""));
    assert_eq!(empty.score, 0.0);
    assert_eq!(empty.reason, "no significant indicators");

    let loaded_text = "you must keep this constraint; we decided we're going with it, \
         fix the error bug with a workaround, this is required";
    let loaded = Message {
        role: Role::User,
        content: vec![
            ContentBlock::Text {
                text: loaded_text.to_string(),
                cache_control: None,
            },
            ContentBlock::Text {
                text: loaded_text.to_string(),
                cache_control: None,
            },
        ],
        timestamp: None,
        tool_duration_ms: None,
    };
    let score = ImportanceScorer::score_message(&loaded);
    assert_eq!(score.score, 1.0, "score caps at 1.0: {score:?}");
    assert!(score.has_preferences && score.has_decisions && score.has_errors);

    let write = ImportanceScorer::score_message(&tool_use("c", "write"));
    let grep = ImportanceScorer::score_message(&tool_use("c", "grep"));
    assert!(write.score > grep.score);

    let error = ImportanceScorer::score_message(&tool_result("c", "failed", Some(true)));
    let ok = ImportanceScorer::score_message(&tool_result("c", "done", Some(false)));
    assert!(error.has_tool_results && error.has_errors);
    assert!(error.score > ok.score);
}

#[test]
fn important_indices_ratio_edges() {
    let history = vec![
        user("you must remember this required constraint"),
        assistant("ok"),
        assistant("sure"),
        user("plain"),
    ];
    assert!(ImportanceScorer::get_important_indices(&history, 0.0).is_empty());
    assert!(ImportanceScorer::get_important_indices(&history, -1.0).is_empty());
    let quarter = ImportanceScorer::get_important_indices(&history, 0.25);
    assert_eq!(quarter.len(), 1);
    assert!(quarter.contains(&0), "the constraint message ranks first");
    assert_eq!(
        ImportanceScorer::get_important_indices(&history, 1.0).len(),
        4
    );
    assert_eq!(
        ImportanceScorer::get_important_indices(&history, 5.0).len(),
        4
    );
    assert!(ImportanceScorer::get_important_indices(&[], 0.5).is_empty());
    let all = ImportanceScorer::score_all_messages(&history);
    assert_eq!(
        all.iter().map(|(idx, _)| *idx).collect::<Vec<_>>(),
        vec![0, 1, 2, 3]
    );
}

#[test]
fn quality_analyzer_empty_and_fully_kept_histories() {
    let empty = QualityAnalyzer::analyze_quality(&[], &HashSet::new(), &[]);
    assert_eq!(empty.important_content_preserved, 1.0);
    assert_eq!(empty.recommended_action, QualityAction::Acceptable);
    assert!(!QualityAnalyzer::should_skip_compaction(&empty));

    let history = vec![user("hello"), assistant("hi")];
    let kept: HashSet<usize> = [0, 1].into_iter().collect();
    let quality = QualityAnalyzer::analyze_quality(&history, &kept, &[]);
    assert_eq!(quality.avg_importance_dropped, 0.0);
    assert!(quality.summary_quality_acceptable);
    assert_eq!(quality.topic_shifts_detected, 0);
}

#[test]
fn quality_analyzer_flags_dropped_important_content() {
    let history = vec![
        user("you must keep this required constraint, we decided we're going with it"),
        assistant("ok"),
        assistant("sure"),
    ];
    let kept: HashSet<usize> = [1, 2].into_iter().collect();
    let quality = QualityAnalyzer::analyze_quality(&history, &kept, &[]);
    assert_eq!(quality.important_content_preserved, 0.0);
    assert_eq!(quality.recommended_action, QualityAction::KeepMoreMessages);
    assert!(!quality.summary_quality_acceptable);
    assert!(QualityAnalyzer::should_skip_compaction(&quality));
    assert!(quality.avg_importance_dropped > quality.avg_importance_kept);
}

#[test]
fn tool_input_bytes_matches_compact_json_length() {
    for value in [
        serde_json::json!(null),
        serde_json::json!(true),
        serde_json::json!(42),
        serde_json::json!(-1.5),
        serde_json::json!("plain"),
        serde_json::json!("with \"quotes\" and \n newline and 日本語"),
        serde_json::json!({"a": [1, {"b": null}], "c": {"d": "e"}}),
        serde_json::json!([]),
        serde_json::json!({}),
    ] {
        assert_eq!(
            tool_input_bytes(&value),
            serde_json::to_string(&value).unwrap().len(),
            "{value}"
        );
    }
    // Bounded rendering: exactly at the preview limit stays unmarked.
    let at_limit = serde_json::json!("x".repeat(318)); // +2 quotes = 320
    assert_eq!(bounded_tool_input(&at_limit).len(), 320);
    assert!(!bounded_tool_input(&at_limit).contains("truncated"));
    let over = serde_json::json!("x".repeat(400));
    let rendered = bounded_tool_input(&over);
    assert!(rendered.contains("truncated from 402 bytes"), "{rendered}");
}

#[test]
fn emergency_summary_empty_input_and_small_budget_bound() {
    let out = build_emergency_summary_text(None, 0, 0, 0, &[]);
    assert!(out.contains("0 messages were dropped"), "{out}");
    assert!(out.len() <= 1_024, "{} bytes", out.len());

    let history: Vec<Message> = (0..100)
        .map(|i| user(&format!("request {i} {}", "detail ".repeat(100))))
        .collect();
    let out =
        build_emergency_summary_text(Some(&"prior ".repeat(2_000)), 100, 500_000, 10, &history);
    assert!(out.len() <= 1_024, "{} bytes", out.len());
    assert!(out.contains("100 messages were dropped"), "{out}");
}

#[test]
fn emergency_summary_caps_evidence_lines_to_latest_eight() {
    let mut history = Vec::new();
    for i in 0..12 {
        history.push(assistant(&format!(
            "surface-{i} | attempt | result | reopen: never"
        )));
    }
    // Exact repeats are carried once.
    history.push(assistant("surface-11 | attempt | result | reopen: never"));
    let out = build_emergency_summary_text(None, history.len(), 100_000, 100_000, &history);
    assert!(
        !out.contains("surface-0 |"),
        "oldest evidence drained: {out}"
    );
    assert!(!out.contains("surface-3 |"), "{out}");
    assert!(out.contains("surface-4 |"), "{out}");
    assert!(out.contains("surface-11 |"), "{out}");
    assert_eq!(out.matches("surface-11 |").count(), 1);
}

#[test]
fn emergency_summary_keeps_latest_three_errors_in_order() {
    let mut history = Vec::new();
    for i in 0..5 {
        history.push(tool_result(
            &format!("c{i}"),
            &format!("failure-{i}"),
            Some(true),
        ));
    }
    history.push(tool_result("ok", "success", Some(false)));
    let out = build_emergency_summary_text(None, history.len(), 100_000, 100_000, &history);
    assert!(!out.contains("failure-0"), "{out}");
    assert!(!out.contains("failure-1"), "{out}");
    let pos2 = out.find("failure-2").expect("failure-2 kept");
    let pos3 = out.find("failure-3").expect("failure-3 kept");
    let pos4 = out.find("failure-4").expect("failure-4 kept");
    assert!(pos2 < pos3 && pos3 < pos4, "{out}");
}

#[test]
fn emergency_summary_lists_tools_sorted_and_files_grouped() {
    let history = vec![
        tool_use("a", "write"),
        tool_use("b", "grep"),
        user("touch src/lib.rs and src/main.rs plus Cargo.toml"),
    ];
    let out = build_emergency_summary_text(None, 3, 100_000, 100_000, &history);
    assert!(out.contains("Tools used: grep, write"), "{out}");
    assert!(out.contains("src/{lib.rs, main.rs}"), "{out}");
    assert!(out.contains("Cargo.toml"), "{out}");
}

#[test]
fn compaction_constants_form_a_sane_ladder() {
    const {
        assert!(MANUAL_COMPACT_MIN_THRESHOLD < COMPACTION_THRESHOLD);
        assert!(COMPACTION_THRESHOLD < CRITICAL_THRESHOLD);
        assert!(CRITICAL_THRESHOLD < 1.0);
        assert!(MIN_TURNS_TO_KEEP < RECENT_TURNS_TO_KEEP);
        assert!(ADAPTIVE_THRESHOLD_MIN < ADAPTIVE_THRESHOLD_MAX);
        assert!(IMPORTANCE_LOW < IMPORTANCE_MEDIUM);
        assert!(IMPORTANCE_MEDIUM < IMPORTANCE_HIGH);
        assert!(IMPORTANCE_HIGH < IMPORTANCE_CRITICAL);
        assert!(SUMMARY_MAX_CHARS < SUMMARY_HARD_MAX_CHARS);
        assert!(EMERGENCY_IMAGE_MAX_CHARS < EMERGENCY_TOOL_RESULT_MAX_CHARS);
        assert!(CHARS_PER_TOKEN == 4);
        assert!(DEFAULT_TOKEN_BUDGET > SYSTEM_OVERHEAD_TOKENS);
    }
}
