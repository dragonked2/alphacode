use super::*;

/// The summarizer prompt must not carry whole file bodies. A `write` call
/// embeds the entire file in `input`, and before this bound the compaction
/// request was larger than the transcript it was compressing.
#[test]
fn tool_inputs_are_bounded_in_the_summary_prompt() {
    let body = "x".repeat(50_000);
    let input = serde_json::json!({"file_path": "/tmp/big.rs", "content": body});
    let rendered = bounded_tool_input(&input);
    assert!(
        rendered.len() < 1_000,
        "tool input was not bounded: {} chars",
        rendered.len()
    );
    assert!(rendered.contains("truncated from"));
    // Small inputs stay readable and unmarked.
    let small = serde_json::json!({"command": "cargo test"});
    assert_eq!(bounded_tool_input(&small), small.to_string());
}

#[test]
fn summary_preserves_edit_target_and_failure() {
    let input = serde_json::json!({
        "filePath": "src/main.rs",
        "old_string": "repeat".repeat(2000),
        "new_string": "updated".repeat(2000),
    });
    let old_line = format!("[Tool: edit - {}]", bounded_tool_input(&input));
    let messages = [
        Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "edit-1".into(),
                name: "edit".into(),
                input,
                thought_signature: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        },
        Message {
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: "edit-1".into(),
                content: "No match".into(),
                is_error: Some(true),
            }],
            timestamp: None,
            tool_duration_ms: None,
        },
    ];
    let summary = build_compaction_conversation_text(&messages, None);
    let line = summary
        .lines()
        .find(|line| line.starts_with("[Tool:"))
        .unwrap();
    assert_eq!(line, "[Tool: edit -> src/main.rs]");
    assert!(summary.contains("[Tool error: No match]"));
    assert!(old_line.len() > line.len() * 10);
}

#[test]
fn emergency_summary_keeps_recent_failed_results() {
    let messages: Vec<_> = (0..5)
        .map(|index| Message {
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: index.to_string(),
                content: format!("failure {index}"),
                is_error: Some(true),
            }],
            timestamp: None,
            tool_duration_ms: None,
        })
        .collect();
    let mut messages = messages;
    messages.push(Message {
        role: Role::Assistant,
        content: vec![ContentBlock::ToolUse {
            id: "edit".into(),
            name: "edit".into(),
            input: serde_json::json!({"filePath": "src/important.rs"}),
            thought_signature: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    });
    messages.push(Message {
        role: Role::User,
        content: vec![ContentBlock::ToolResult {
            tool_use_id: "empty".into(),
            content: "  ".into(),
            is_error: Some(true),
        }],
        timestamp: None,
        tool_duration_ms: None,
    });
    let summary = build_emergency_summary_text(None, 6, 1000, 500, &messages);
    assert!(summary.contains("failure 2; failure 3; failure 4"));
    assert!(summary.contains("important.rs"));
    assert!(!summary.contains("failure 1"));
}

/// A summarized transcript must never embed the raw file body, but it must
/// still record which file was touched so continuation stays possible.
#[test]
fn conversation_text_records_paths_without_file_bodies() {
    let message = Message {
        role: Role::Assistant,
        content: vec![ContentBlock::ToolUse {
            id: "call-1".into(),
            name: "write".into(),
            input: serde_json::json!({
                "file_path": "/tmp/generated.rs",
                "content": "y".repeat(20_000),
            }),
            thought_signature: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    };
    let text = build_compaction_conversation_text(&[message], None);
    assert!(text.contains("/tmp/generated.rs"), "{text}");
    assert!(
        text.len() < 2_000,
        "conversation text still carries a file body: {} chars",
        text.len()
    );
}

#[test]
fn effective_context_split_accounting_adds_cache_counters() {
    // Anthropic-style: input is the uncached remainder.
    assert_eq!(
        effective_context_tokens_from_usage("anthropic", 10_000, Some(300_000), Some(5_000)),
        315_000
    );
    assert_eq!(
        effective_context_tokens_from_usage("Claude", 10_000, Some(300_000), None),
        310_000
    );
}

#[test]
fn effective_context_subset_accounting_does_not_double_count() {
    // OpenAI-style: prompt_tokens already includes cached tokens.
    assert_eq!(
        effective_context_tokens_from_usage("openai", 400_000, Some(390_000), None),
        400_000
    );
    // No cache info at all: pass through.
    assert_eq!(
        effective_context_tokens_from_usage("opencode-go", 396_000, None, None),
        396_000
    );
}

#[test]
fn effective_context_infers_split_accounting_from_counter_shape() {
    // cache_read > input implies input can't already contain it.
    assert_eq!(
        effective_context_tokens_from_usage("unknown", 10_000, Some(500_000), None),
        510_000
    );
    // Any cache_creation implies split accounting.
    assert_eq!(
        effective_context_tokens_from_usage("unknown", 10_000, Some(2_000), Some(1_000)),
        13_000
    );
}

#[test]
fn effective_context_zero_input_reports_zero() {
    assert_eq!(
        effective_context_tokens_from_usage("anthropic", 0, Some(300_000), Some(5_000)),
        0
    );
}

#[test]
fn builds_compaction_prompt_with_summary_and_truncated_tool_result() {
    let summary = Summary {
        text: "prior work".to_string(),
        openai_encrypted_content: None,
        covers_up_to_turn: 1,
        original_turn_count: 1,
    };
    let message = Message::user("hello");
    let prompt = build_compaction_prompt(&[message], Some(&summary), 10_000);
    assert!(prompt.contains("## Previous Summary"));
    assert!(prompt.contains("prior work"));
    assert!(prompt.contains("**User:**"));
    assert!(prompt.contains("**Evidence ledger:**"));
}

#[test]
fn summary_keeps_tool_result_final_status() {
    let content = "INITIAL_CONTEXT".to_owned() + &"x".repeat(5_000) + "FINAL_FAILURE";
    let message = Message::tool_result("call-1", &content, true);
    let rendered = build_compaction_conversation_text(&[message], None);
    assert!(rendered.contains("INITIAL_CONTEXT"));
    assert!(rendered.contains("FINAL_FAILURE"));
    assert!(rendered.len() < 900);
}

#[test]
fn compaction_budget_preserves_objective_and_latest_correction() {
    let messages = [
        Message::user("ORIGINAL_OBJECTIVE"),
        Message::user(&"x".repeat(20_000)),
        Message::user("LATEST_CORRECTION"),
    ];
    let budget = SUMMARY_PROMPT.len() + 1_000;
    let prompt = build_compaction_prompt(&messages, None, budget);
    assert!(prompt.len() <= budget);
    assert!(prompt.contains("ORIGINAL_OBJECTIVE"));
    assert!(prompt.contains("LATEST_CORRECTION"));
    assert!(prompt.contains("**Evidence ledger:**"));
}

#[test]
fn compaction_and_recovery_obey_even_tiny_utf8_budgets() {
    let messages = [Message::user(&"界é".repeat(5_000))];
    let content = "start界é".repeat(500) + "FINAL_STATUS";
    for budget in 0..=SUMMARY_PROMPT.len() + 100 {
        assert!(build_compaction_prompt(&messages, None, budget).len() <= budget);
        let recovered = emergency_truncated_tool_result(&content, budget);
        assert!(recovered.len() <= budget);
        if budget >= 100 {
            assert!(recovered.ends_with("FINAL_STATUS"));
        }
    }
}

#[test]
fn truncates_on_utf8_boundary() {
    assert_eq!(truncate_str_boundary("éabc", 1), "");
    assert_eq!(truncate_str_boundary("éabc", 2), "é");
}

#[test]
fn mean_embedding_is_normalized() {
    let a = vec![1.0, 0.0];
    let b = vec![0.0, 1.0];
    let mean = mean_embedding(&[&a, &b], 2);
    let norm = (mean[0] * mean[0] + mean[1] * mean[1]).sqrt();
    assert!((norm - 1.0).abs() < 0.0001);
}

#[test]
fn safe_cutoff_keeps_tool_use_with_tool_result() {
    let tool_use = Message {
        role: Role::Assistant,
        content: vec![ContentBlock::ToolUse {
            id: "call_1".to_string(),
            name: "read".to_string(),
            input: serde_json::json!({"file":"src/lib.rs"}),
            thought_signature: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    };
    let tool_result = Message {
        role: Role::User,
        content: vec![ContentBlock::ToolResult {
            tool_use_id: "call_1".to_string(),
            content: "ok".to_string(),
            is_error: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    };
    let messages = vec![
        Message::user("old"),
        tool_use,
        tool_result,
        Message::user("new"),
    ];

    assert_eq!(safe_compaction_cutoff(&messages, 2), 1);
}

#[test]
fn estimates_prompt_and_tool_overhead_for_all_context_sizes() {
    let summary = Summary {
        text: "abcd".repeat(100),
        openai_encrypted_content: None,
        covers_up_to_turn: 1,
        original_turn_count: 1,
    };

    assert_eq!(estimate_compaction_tokens(Some(&summary), 0, 1_000), 350);
    assert_eq!(estimate_compaction_tokens(Some(&summary), 0, 16_000), 4_100);
    assert_eq!(
        estimate_compaction_tokens(Some(&summary), 0, DEFAULT_TOKEN_BUDGET),
        100 + SYSTEM_OVERHEAD_TOKENS
    );
    assert_eq!(
        estimate_compaction_tokens_from_chars_with_overhead(400, 1_200),
        1_300,
        "the active request's measured prompt prefix must replace the fallback reserve"
    );
}

#[test]
fn image_token_cost_is_bounded_not_base64_length() {
    // Regression: a large base64 image payload must not be counted as ~len/4
    // tokens. Doing so inflated the estimate ~100x and caused repeated
    // back-to-back compactions.
    let huge_base64 = "A".repeat(1_400_000);
    let mut image_msg = Message::user("");
    image_msg.content = vec![ContentBlock::Image {
        media_type: "image/png".to_string(),
        data: huge_base64.clone(),
    }];

    let chars = message_char_count(&image_msg);
    // Flat per-image cost in char-equivalents, far below the raw payload.
    assert_eq!(chars, IMAGE_TOKEN_COST * CHARS_PER_TOKEN);
    assert!(
        chars < huge_base64.len() / 10,
        "image should not be charged anywhere near its base64 length"
    );

    // The token estimate for four such images stays small.
    let tokens = estimate_compaction_tokens_from_chars(chars * 4, DEFAULT_TOKEN_BUDGET);
    assert!(
        tokens < SYSTEM_OVERHEAD_TOKENS + 4 * IMAGE_TOKEN_COST + 10,
        "four images should cost ~{} tokens, got {}",
        SYSTEM_OVERHEAD_TOKENS + 4 * IMAGE_TOKEN_COST,
        tokens
    );
}

#[test]
fn builds_semantic_text_from_relevant_content() {
    let message = Message {
        role: Role::User,
        content: vec![
            ContentBlock::Text {
                text: "hello world".to_string(),
                cache_control: None,
            },
            ContentBlock::ToolResult {
                tool_use_id: "call_1".to_string(),
                content: "tool output".to_string(),
                is_error: None,
            },
        ],
        timestamp: None,
        tool_duration_ms: None,
    };

    assert_eq!(semantic_message_text(&message), "hello world");
    assert_eq!(semantic_goal_text(&[message]), "hello world tool output");
    assert_eq!(semantic_cache_key("stable"), semantic_cache_key("stable"));
}

#[test]
fn builds_emergency_summary_with_tools_and_files() {
    let messages = vec![
        Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "call_1".to_string(),
                name: "read".to_string(),
                input: serde_json::json!({"file":"src/lib.rs"}),
                thought_signature: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        },
        Message::user("Edited src/compaction.rs and Cargo.toml, ignored https://example.com"),
    ];

    let summary = build_emergency_summary_text(Some("previous"), 2, 201_000, 200_000, &messages);
    assert!(summary.contains("previous"));
    assert!(summary.contains("2 messages were dropped"));
    assert!(summary.contains("Tools used: read"));
    assert!(summary.contains("Files:"));
    assert!(summary.contains("Cargo.toml"));
    assert!(summary.contains("src/compaction.rs"));
    assert!(!summary.contains("https://example.com"));
}

#[test]
fn emergency_truncation_is_utf8_safe() {
    // Two-byte (accented Latin) then three-byte (CJK) repeats on purpose: the
    // point is that truncation lands on a real char boundary at either width.
    let original = format!("{}middle{}", "\u{e9}".repeat(20), "\u{5c3e}".repeat(20));
    let truncated = emergency_truncated_tool_result(&original, 25);
    assert!(truncated.len() <= 25);
    assert!(truncated.is_char_boundary(truncated.len()));
}

#[test]
fn emergency_truncation_replaces_large_images_with_text_marker() {
    let mut messages = vec![Message {
        role: Role::User,
        content: vec![ContentBlock::Image {
            media_type: "image/png".to_string(),
            data: "a".repeat(2048),
        }],
        timestamp: None,
        tool_duration_ms: None,
    }];

    let truncated = emergency_truncate_large_payloads(&mut messages, 4000, 1024);
    assert_eq!(truncated, 1);
    match &messages[0].content[0] {
        ContentBlock::Text { text, .. } => {
            assert!(text.contains("Image omitted during emergency context recovery"));
            assert!(text.contains("original_base64_chars=2048"));
        }
        other => panic!("expected image to be replaced with text marker, got {other:?}"),
    }
}

#[test]
fn detects_request_payload_too_large_errors() {
    assert!(is_request_payload_too_large_error(
        "Anthropic API error (413 Payload Too Large): {\"error\":{\"type\":\"request_too_large\",\"message\":\"Request exceeds the maximum size\"}}"
    ));
    assert!(is_request_payload_too_large_error(
        "413 Request Entity Too Large"
    ));
    assert!(is_request_payload_too_large_error("request too large"));
    // Not a payload error — should not match.
    assert!(!is_request_payload_too_large_error(
        "rate limit exceeded, retry after 20s"
    ));
    // Embedded digits must not trip the standalone 413 check.
    assert!(!is_request_payload_too_large_error(
        "model version 4130 is unavailable"
    ));
}

fn image_msg(data_len: usize) -> Message {
    Message {
        role: Role::User,
        content: vec![ContentBlock::Image {
            media_type: "image/png".to_string(),
            data: "a".repeat(data_len),
        }],
        timestamp: None,
        tool_duration_ms: None,
    }
}

#[test]
fn strip_large_images_drops_oldest_until_under_budget() {
    // Four 1000-char images = 4000 total; budget 2500 should drop the two
    // oldest (leaving 2000 <= 2500), keeping the two most recent.
    let mut messages = vec![
        image_msg(1000),
        image_msg(1000),
        image_msg(1000),
        image_msg(1000),
    ];

    let stripped = emergency_strip_large_images(&mut messages, 2500);
    assert_eq!(stripped, 2);
    // Oldest two replaced with text markers.
    assert!(matches!(messages[0].content[0], ContentBlock::Text { .. }));
    assert!(matches!(messages[1].content[0], ContentBlock::Text { .. }));
    // Most recent two preserved as images.
    assert!(matches!(messages[2].content[0], ContentBlock::Image { .. }));
    assert!(matches!(messages[3].content[0], ContentBlock::Image { .. }));
    if let ContentBlock::Text { text, .. } = &messages[0].content[0] {
        assert!(text.contains("Image omitted during request-size recovery"));
        assert!(text.contains("original_base64_chars=1000"));
    }
}

#[test]
fn strip_large_images_noop_when_under_budget() {
    let mut messages = vec![image_msg(500), image_msg(500)];
    let stripped = emergency_strip_large_images(&mut messages, 4000);
    assert_eq!(stripped, 0);
    assert!(matches!(messages[0].content[0], ContentBlock::Image { .. }));
    assert!(matches!(messages[1].content[0], ContentBlock::Image { .. }));
}

#[test]
fn strip_large_images_strips_all_when_single_image_exceeds_budget() {
    // Even a lone over-budget image is stripped (better than re-sending an
    // oversized request that the provider will reject again).
    let mut messages = vec![image_msg(8000)];
    let stripped = emergency_strip_large_images(&mut messages, 2000);
    assert_eq!(stripped, 1);
    assert!(matches!(messages[0].content[0], ContentBlock::Text { .. }));
}

#[test]
fn compact_file_list_groups_by_directory() {
    let files = vec![
        "src/foo.rs".to_string(),
        "src/bar.rs".to_string(),
        "tests/baz.rs".to_string(),
    ];
    let compact = compact_file_list(&files);
    // Should group src/ files together
    assert!(compact.contains("src/{"), "expected grouping: {compact}");
    assert!(compact.contains("foo.rs"));
    assert!(compact.contains("bar.rs"));
    assert!(compact.contains("tests/baz.rs"));
}

#[test]
fn compact_file_list_single_file_no_grouping() {
    let files = vec!["src/only.rs".to_string()];
    let compact = compact_file_list(&files);
    assert_eq!(compact, "src/only.rs");
}

#[test]
fn compact_file_list_empty() {
    let compact = compact_file_list(&[]);
    assert!(compact.is_empty());
}

// ========== New tests for enhanced compaction features ==========

#[test]
fn adaptive_thresholds_adjust_for_complex_tasks() {
    let mut thresholds = AdaptiveThresholds::new();
    assert_eq!(thresholds.compaction_threshold, COMPACTION_THRESHOLD);

    // Simulate rapid context growth (complex task)
    thresholds.update(0.3);
    thresholds.update(0.5);
    thresholds.update(0.7);

    assert!(thresholds.is_complex_task);
    assert!(thresholds.task_complexity > 0.5);
    assert!(thresholds.compaction_threshold < COMPACTION_THRESHOLD);
}

#[test]
fn adaptive_thresholds_stay_within_bounds() {
    let mut thresholds = AdaptiveThresholds::new();

    // Extreme growth
    thresholds.update(0.1);
    thresholds.update(0.5);
    thresholds.update(0.95);

    assert!(thresholds.compaction_threshold >= ADAPTIVE_THRESHOLD_MIN);
    assert!(thresholds.compaction_threshold <= ADAPTIVE_THRESHOLD_MAX);
}

#[test]
fn adaptive_thresholds_recommended_turns_for_complex_tasks() {
    let mut thresholds = AdaptiveThresholds::new();
    thresholds.is_complex_task = true;
    thresholds.task_complexity = 0.8;

    assert!(thresholds.recommended_recent_turns() > RECENT_TURNS_TO_KEEP);
}

#[test]
fn topic_detector_detects_shifts() {
    let mut detector = TopicDetector::new();

    // Use complementary bit patterns so XOR produces maximum differing
    // bits (low similarity). Values are small enough that 3x sum won't
    // overflow u64.
    let similar_hash = 0x5555_5555_5555u64; // alternating 01 bits
    let different_hash = 0xAAAA_AAAA_AAAAu64; // alternating 10 bits

    // Fill window with same-topic messages
    for _ in 0..6 {
        assert!(!detector.add_message(similar_hash));
    }

    // Add different-topic messages — XOR of these two values has 48
    // differing bits out of 64 → similarity ≈ 0.25 < threshold 0.3
    for _ in 0..3 {
        detector.add_message(different_hash);
    }
    assert!(detector.has_topic_shifts());
}

#[test]
fn topic_detector_needs_minimum_messages() {
    let mut detector = TopicDetector::new();

    // Not enough messages to detect shifts
    assert!(!detector.add_message(0x1234));
    assert!(!detector.add_message(0x5678));
    assert!(!detector.has_topic_shifts());
}

#[test]
fn importance_scorer_identifies_user_preferences() {
    let msg = Message::user("You must use TypeScript and the error is critical");
    let score = ImportanceScorer::score_message(&msg);

    assert!(score.has_preferences);
    assert!(score.has_errors);
    assert!(score.score > IMPORTANCE_MEDIUM);
}

#[test]
fn importance_scorer_identifies_decisions() {
    let mut msg = Message::user("");
    msg.content = vec![ContentBlock::ToolUse {
        id: "call_1".to_string(),
        name: "write".to_string(),
        input: serde_json::json!({"file_path": "src/main.rs"}),
        thought_signature: None,
    }];
    let score = ImportanceScorer::score_message(&msg);

    assert!(score.score > 0.0);
    assert!(score.reason.contains("file modification"));
}

#[test]
fn importance_scorer_ranks_messages() {
    let messages = vec![
        Message::user("normal message"),
        Message::user("This is required and must work correctly"),
        Message::user("another normal message"),
    ];

    let indices = ImportanceScorer::get_important_indices(&messages, 0.5);
    // Should include at least one message
    assert!(!indices.is_empty());
}

#[test]
fn quality_analyzer_evaluates_compaction() {
    let messages = vec![
        Message::user("normal"),
        Message::user("This must be preserved exactly"),
        Message::user("another normal"),
        Message::user("more normal content"),
    ];

    let mut kept = HashSet::new();
    kept.insert(1); // Keep the important message

    let quality = QualityAnalyzer::analyze_quality(&messages, &kept, &[]);

    assert!(quality.important_content_preserved >= 0.5);
    assert!(quality.avg_importance_kept > quality.avg_importance_dropped);
}

#[test]
fn quality_analyzer_recommends_keep_more_when_important_content_dropped() {
    // Build a message that scores above IMPORTANCE_HIGH (0.6) so it's
    // counted as high-importance content. User role (+0.1) + preference
    // keywords ("must", "required", "constraint") (+0.3 each) + decision
    // keywords ("decided", "let's") (+0.25 each) gets us above 0.6.
    let messages = vec![
        Message::user("This must be done exactly as required and I decided we need constraint"),
        Message::user("normal message"),
        Message::user("normal message 2"),
    ];

    let mut kept = HashSet::new();
    kept.insert(1); // Keep only normal message

    let quality = QualityAnalyzer::analyze_quality(&messages, &kept, &[]);

    assert_eq!(quality.recommended_action, QualityAction::KeepMoreMessages);
}

#[test]
fn quality_analyzer_recommends_topic_aware_when_shifts_detected() {
    let messages = vec![Message::user("normal")];
    let kept = HashSet::from([0]);

    let shifts = vec![TopicShift {
        message_index: 5,
        pre_shift_similarity: 0.8,
        post_shift_similarity: 0.2,
        shift_magnitude: 0.6,
        is_significant: true,
    }];

    let quality = QualityAnalyzer::analyze_quality(&messages, &kept, &shifts);

    assert_eq!(
        quality.recommended_action,
        QualityAction::UseTopicAwareSummarization
    );
}

#[test]
fn hash_similarity_produces_valid_range() {
    let sim = hash_similarity(0xFFFFFFFFFFFFFFFF, 0xFFFFFFFFFFFFFFFF);
    assert!((sim - 1.0).abs() < 0.001);

    let sim = hash_similarity(0xFFFFFFFFFFFFFFFF, 0x0000000000000000);
    assert!((sim - 0.0).abs() < 0.001);
}

#[test]
fn collect_lessons_learned_finds_workarounds() {
    let msg = Message::user("Important: we found a workaround for the race condition");
    let mut lessons = Vec::new();

    collect_lessons_learned(&msg, &mut lessons);

    assert!(!lessons.is_empty());
    assert!(lessons[0].contains("workaround"));
}

#[test]
fn build_compaction_prompt_with_topic_shifts() {
    let messages = vec![Message::user("test")];
    let shifts = vec![TopicShift {
        message_index: 5,
        pre_shift_similarity: 0.8,
        post_shift_similarity: 0.2,
        shift_magnitude: 0.6,
        is_significant: true,
    }];

    let prompt = build_compaction_prompt_with_context(&messages, None, 10_000, Some(&shifts), None);

    assert!(prompt.contains("Topic Boundaries Detected"));
    assert!(prompt.contains("Evidence ledger lines"));
}

#[test]
fn build_compaction_prompt_with_adaptive_thresholds() {
    let messages = vec![Message::user("test")];
    let mut thresholds = AdaptiveThresholds::new();
    thresholds.is_complex_task = true;
    thresholds.task_complexity = 0.8;

    let prompt =
        build_compaction_prompt_with_context(&messages, None, 10_000, None, Some(&thresholds));

    assert!(prompt.contains("Task Complexity"));
}

#[test]
fn rolling_window_matches_full_unicode_slicing() {
    let large = "a\u{1f4bb}\u{03b1}".repeat(2048);
    let chunks = ["original request", &large, "\n", &large, "latest result"];
    let full = chunks.concat();
    for budget in 0..150 {
        let mut window = TranscriptWindow::new(budget);
        for chunk in chunks {
            window.push_str(chunk);
            assert!(window.text.len() <= 3 * budget);
        }
        let expected = if budget < 3 {
            tail_str_boundary(&full, budget).to_owned()
        } else {
            let head = truncate_str_boundary(&full, (budget - 3) / 3);
            let tail = tail_str_boundary(&full, budget - 3 - head.len());
            format!("{head}...{tail}")
        };
        assert_eq!(window.finish("..."), expected);
    }
}

#[test]
fn large_json_preview_drops_partial_unicode() {
    let value = serde_json::json!("\u{1f4bb}".repeat(100_000));
    let preview = bounded_tool_input(&value);
    assert!(!preview.contains('\u{fffd}'));
    assert!(preview.ends_with("(truncated from 400002 bytes)"));
}

#[test]
fn repeated_emergency_compaction_preserves_scope_and_latest_correction() {
    let mut summary = String::new();
    for round in 0..40 {
        let mut dropped = Vec::new();
        if round == 0 {
            dropped.push(Message::user(
                "Keep the export compatible with older clients",
            ));
        }
        for n in 0..20 {
            dropped.push(Message::user(&format!(
                "Review module {n} {}",
                "x".repeat(800)
            )));
        }
        dropped.push(Message::user(&format!("No UI {round}")));
        dropped.push(Message::user("[automated reminder] continue"));
        summary =
            build_emergency_summary_text(Some(&summary), dropped.len(), 20_000, 2048, &dropped);
        assert!(summary.len() <= 2048);
        assert!(summary.contains("Keep the export compatible"));
        assert!(summary.contains(&format!("No UI {round}")));
        assert!(!summary.contains("[automated reminder]"));
    }
}

#[test]
fn compaction_rescues_user_direction_buried_between_results() {
    let body = "x".repeat(10_000);
    let messages = [
        Message::user("ORIGINAL_SCOPE"),
        Message::tool_result("a", &body, false),
        Message::user("Keep public names unchanged."),
        Message::user("[System reminder: retry the last step]"),
        Message::tool_result("b", &format!("{body}FINAL_STATUS"), false),
    ];
    let budget = SUMMARY_PROMPT.len() + 800;
    let prompt = build_compaction_prompt(&messages, None, budget);
    assert!(prompt.len() <= budget);
    assert!(prompt.contains("ORIGINAL_SCOPE"));
    assert_eq!(prompt.matches("Keep public names unchanged.").count(), 1);
    assert!(prompt.contains("FINAL_STATUS"));
    assert!(!prompt.contains("retry the last step"));
}

#[test]
fn tool_byte_accounting_matches_compact_json_for_large_escaped_inputs() {
    let input = serde_json::json!({
        "path": "src/example.rs",
        "body": "line\n\"quoted\"\t\\\u{754c}".repeat(80_000),
        "metadata": [null, true, 42]
    });
    let mut counter = JsonPreview::<0>::default();
    serde_json::to_writer(&mut counter, &input).unwrap();
    assert_eq!(counter.bytes.capacity(), 0);
    assert_eq!(tool_input_bytes(&input), input.to_string().len());
}

#[test]
fn generated_summary_is_normalized_deduplicated_and_bounded() {
    let repeated = "**Persistent objective:** ship it\n\n\n**Persistent objective:** ship it\n\n- changed src/a.rs\n";
    let normalized = compact_generated_summary(repeated, 200);
    assert_eq!(normalized.matches("Persistent objective").count(), 1);
    assert!(!normalized.contains("\n\n\n"));
    assert!(normalized.len() <= 200);

    let mut text = String::from("FIRST_OBJECTIVE\n");
    text.push_str(
        &(0..200)
            .map(|i| format!("- detail line {i}: {}", "x".repeat(40)))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    text.push_str("\nLAST_NEXT_ACTION");
    let bounded = compact_generated_summary(&text, 400);
    assert!(bounded.len() <= 400, "bounded len {}", bounded.len());
    assert!(bounded.contains("FIRST_OBJECTIVE"));
    assert!(bounded.contains("LAST_NEXT_ACTION"));
    assert!(bounded.contains("summary middle omitted"));
    assert!(bounded.is_char_boundary(bounded.len()));

    let tiny = compact_generated_summary(&text, 12);
    assert!(tiny.len() <= 12);
    assert!(tiny.is_char_boundary(tiny.len()));
    assert_eq!(compact_generated_summary(&text, 0), "");
}

#[test]
fn generated_summary_cap_scales_with_context_window() {
    assert_eq!(summary_char_limit(0), SUMMARY_MIN_CHARS);
    assert!(summary_char_limit(8_000) <= SUMMARY_MAX_CHARS);
    assert_eq!(summary_char_limit(200_000), SUMMARY_MAX_CHARS);
    assert_eq!(summary_char_limit(1_000_000), SUMMARY_MAX_CHARS);
    assert!(SUMMARY_PROMPT.contains("Hard limit: {summary_char_budget} characters"));
    assert!(TOPIC_AWARE_SUMMARY_PROMPT.contains("Hard limit: {summary_char_budget} characters"));
}

#[test]
fn emergency_summary_stays_compact_for_large_context_windows() {
    let mut messages = Vec::new();
    for i in 0..30 {
        messages.push(Message::user(&format!(
            "Constraint {i} {}",
            "y".repeat(400)
        )));
    }
    messages.push(Message::user("LATEST_CORRECTION"));

    let mut previous = String::from("ORIGINAL_OBJECTIVE\n");
    for i in 0..200 {
        previous.push_str(&format!("old line {i} {}\n", "z".repeat(200)));
    }
    let summary = build_emergency_summary_text(Some(&previous), 80, 205_000, 200_000, &messages);
    assert!(summary.len() <= 4096, "summary len {}", summary.len());
    assert!(summary.contains("ORIGINAL_OBJECTIVE"));
    assert!(summary.contains("LATEST_CORRECTION"));
    assert!(summary.contains("80 messages were dropped"));
}

#[test]
fn summary_prompt_demands_structured_evidence_and_protects_blocked() {
    for prompt in [SUMMARY_PROMPT, TOPIC_AWARE_SUMMARY_PROMPT] {
        assert!(prompt.contains("reopen:"), "{prompt}");
        assert!(prompt.contains("CONFIRMED"), "{prompt}");
        assert!(prompt.contains("CANDIDATE"), "{prompt}");
        assert!(prompt.contains("[hunt-state-pin]"), "{prompt}");
        assert!(prompt.contains("never"), "{prompt}");
        // The summary replaces the operator's turns; unpinned, its language
        // anchored resumed narration and sessions flipped language.
        assert!(
            prompt.contains("same language the operator writes in"),
            "{prompt}"
        );
    }
    assert!(
        SUMMARY_PROMPT
            .contains("surface-or-endpoint | attempt | result (status/evidence) | reopen:")
    );
    assert!(SUMMARY_PROMPT.contains("item | blocker | reopen:"));
    let filled = summary_prompt_with_budget(SUMMARY_PROMPT, 12_345);
    assert!(filled.contains("Hard limit: 12345 characters"));
    assert!(!filled.contains("{summary_char_budget}"));
}

#[test]
fn summary_budget_scales_with_compacted_size_and_always_shrinks() {
    // Ordinary compaction keeps the base cap.
    assert_eq!(summary_char_limit_for(200_000, 10_000), SUMMARY_MAX_CHARS);
    // A ~231k-token fold (~924k chars) earns the hard evidence ceiling,
    // still a >98% reduction.
    let large = summary_char_limit_for(200_000, 924_000);
    assert_eq!(large, SUMMARY_HARD_MAX_CHARS);
    assert!(large * 50 < 924_000);
    // Mid-size folds scale at the retention divisor.
    assert_eq!(summary_char_limit_for(200_000, 100_000), 4_000);
    // Small windows cap by window share, and the summary never exceeds a
    // quarter of what it replaces.
    assert!(summary_char_limit_for(32_000, 924_000) <= 32_000 * CHARS_PER_TOKEN / 20);
    assert!(summary_char_limit_for(200_000, 4_000) <= 1_000);
    assert_eq!(summary_char_limit_for(0, 0), SUMMARY_MIN_CHARS);
}

#[test]
fn truncation_protects_evidence_blocked_and_findings_lines() {
    let mut text = String::from("**Persistent objective:** keep hunting\n");
    for i in 0..120 {
        text.push_str(&format!("- prose detail {i}: {}\n", "x".repeat(50)));
    }
    text.push_str("**Evidence ledger:**\n");
    text.push_str("- /api/items | GET id=1 as other user | 403 denied | reopen: never\n");
    text.push_str("**Findings:**\n");
    text.push_str("- F-1 CONFIRMED stored issue, evidence in report\n");
    text.push_str("**Blocked:**\n");
    text.push_str("- admin surface | no test account | reopen: account issued\n");
    for i in 0..120 {
        text.push_str(&format!("- trailing prose {i}: {}\n", "y".repeat(50)));
    }
    text.push_str("**Active tasks:** next step here");
    let bounded = compact_generated_summary(&text, 1_200);
    assert!(bounded.len() <= 1_200, "len {}", bounded.len());
    assert!(bounded.contains("/api/items | GET id=1"), "{bounded}");
    assert!(bounded.contains("F-1 CONFIRMED"), "{bounded}");
    assert!(bounded.contains("reopen: account issued"), "{bounded}");
    assert!(bounded.contains("Persistent objective"), "{bounded}");
}

#[test]
fn emergency_summary_carries_blocked_and_finding_lines_verbatim() {
    let messages = vec![
        Message::user("hunt the thing"),
        Message::tool_result(
            "call-1",
            "noise\n- admin | no account | reopen: account issued\nmore noise",
            false,
        ),
        Message::assistant_text("F-2 CANDIDATE issue on /api/items, needs proof"),
    ];
    let summary = build_emergency_summary_text(None, 3, 50_000, 200_000, &messages);
    assert!(summary.contains("reopen: account issued"), "{summary}");
    assert!(summary.contains("F-2 CANDIDATE"), "{summary}");
    assert!(summary.len() <= 4_096);
}

#[test]
fn content_char_count_charges_nothing_for_history_only_reasoning() {
    // ReasoningTrace is preserved for transcript recall but never replayed
    // to a provider, so it must not inflate the prompt-size estimate.
    // Native replay reasoning stays counted.
    let trace = [ContentBlock::ReasoningTrace {
        text: "x".repeat(10_000),
    }];
    assert_eq!(content_char_count(&trace), 0);

    let native = [ContentBlock::Reasoning {
        text: "x".repeat(10_000),
    }];
    assert_eq!(content_char_count(&native), 10_000);

    let signed = [ContentBlock::AnthropicThinking {
        thinking: "x".repeat(100),
        signature: "s".repeat(20),
    }];
    assert_eq!(content_char_count(&signed), 120);

    let mixed = [
        ContentBlock::Text {
            text: "hello".to_string(),
            cache_control: None,
        },
        ContentBlock::ReasoningTrace {
            text: "y".repeat(5_000),
        },
    ];
    assert_eq!(content_char_count(&mixed), 5);
}
