//! Depth tests for session wire types: serialization round-trips, legacy
//! field defaults, omission rules, and the session-search helpers.
//! Complements the inline `session_search_tests` in `mod.rs`.

use super::*;
use crate::alphacode_message_types::CacheControl;

fn text_block(text: &str) -> ContentBlock {
    ContentBlock::Text {
        text: text.to_string(),
        cache_control: None,
    }
}

fn stored(id: &str, role: Role, content: Vec<ContentBlock>) -> StoredMessage {
    StoredMessage {
        id: id.to_string(),
        role,
        content,
        display_role: None,
        timestamp: None,
        tool_duration_ms: None,
        token_usage: None,
    }
}

fn round_trip_value<T: Serialize>(value: &T) -> serde_json::Value {
    serde_json::to_value(value).expect("serialize")
}

#[test]
fn resume_target_every_variant_round_trips_with_stable_id() {
    let targets = vec![
        (
            ResumeTarget::AlphacodeSession {
                session_id: "session_fox_1".into(),
            },
            "session_fox_1",
        ),
        (
            ResumeTarget::ClaudeCodeSession {
                session_id: "cc-1".into(),
                session_path: "/tmp/cc.jsonl".into(),
            },
            "cc-1",
        ),
        (
            ResumeTarget::CodexSession {
                session_id: "cx-1".into(),
                session_path: "/tmp/cx.jsonl".into(),
            },
            "cx-1",
        ),
        (
            ResumeTarget::PiSession {
                session_path: "/tmp/pi.jsonl".into(),
            },
            "/tmp/pi.jsonl",
        ),
        (
            ResumeTarget::OpenCodeSession {
                session_id: "oc-1".into(),
                session_path: "/tmp/oc.json".into(),
            },
            "oc-1",
        ),
        (
            ResumeTarget::CursorSession {
                session_id: "cu-1".into(),
                session_path: "/tmp/cu.json".into(),
            },
            "cu-1",
        ),
    ];
    for (target, stable) in targets {
        assert_eq!(target.stable_id(), stable);
        let json = serde_json::to_string(&target).unwrap();
        let back: ResumeTarget = serde_json::from_str(&json).unwrap();
        assert_eq!(back, target);
        assert_eq!(back.stable_id(), stable);
    }
}

#[test]
fn resume_target_unknown_variant_and_missing_fields_are_rejected() {
    assert!(
        serde_json::from_str::<ResumeTarget>(r#"{"FutureSession":{"session_id":"x"}}"#).is_err()
    );
    assert!(serde_json::from_str::<ResumeTarget>(r#"{"AlphacodeSession":{}}"#).is_err());
    assert!(serde_json::from_str::<ResumeTarget>(r#""session_fox""#).is_err());
    assert!(serde_json::from_str::<ResumeTarget>("null").is_err());
}

#[test]
fn rendered_message_round_trips_tool_data_and_stored_index() {
    let rendered = RenderedMessage {
        role: "assistant".into(),
        content: "running it".into(),
        tool_calls: vec!["read".into(), "grep".into()],
        tool_data: Some(ToolCall {
            id: "call-9".into(),
            name: "read".into(),
            input: serde_json::json!({"path": "src/lib.rs", "nested": {"n": [1, 2, null]}}),
            intent: Some("inspect".into()),
            thought_signature: None,
        }),
        stored_index: Some(41),
    };
    let value = round_trip_value(&rendered);
    assert_eq!(value["stored_index"], 41);
    assert_eq!(
        value["tool_data"]["input"]["nested"]["n"][2],
        serde_json::Value::Null
    );
    let back: RenderedMessage = serde_json::from_value(value).unwrap();
    assert_eq!(back.role, "assistant");
    assert_eq!(back.tool_calls, vec!["read", "grep"]);
    assert_eq!(back.tool_data.unwrap().intent.as_deref(), Some("inspect"));
    assert_eq!(back.stored_index, Some(41));
}

#[test]
fn rendered_message_omits_none_stored_index_and_defaults_when_legacy() {
    let rendered = RenderedMessage {
        role: "user".into(),
        content: "hi".into(),
        tool_calls: Vec::new(),
        tool_data: None,
        stored_index: None,
    };
    let value = round_trip_value(&rendered);
    assert!(value.get("stored_index").is_none(), "got {value}");
    // A payload written before stored_index existed still parses.
    let legacy: RenderedMessage =
        serde_json::from_str(r#"{"role":"user","content":"hi","tool_calls":[],"tool_data":null}"#)
            .unwrap();
    assert_eq!(legacy.stored_index, None);
    assert!(legacy.tool_data.is_none());
}

#[test]
fn rendered_compacted_history_info_defaults_and_round_trips() {
    let legacy: RenderedCompactedHistoryInfo = serde_json::from_str(
        r#"{"total_messages":30,"visible_messages":10,"remaining_messages":20}"#,
    )
    .unwrap();
    assert_eq!(legacy.hidden_user_prompts, 0);
    let full = RenderedCompactedHistoryInfo {
        total_messages: 30,
        visible_messages: 10,
        remaining_messages: 20,
        hidden_user_prompts: 4,
    };
    let back: RenderedCompactedHistoryInfo =
        serde_json::from_value(round_trip_value(&full)).unwrap();
    assert_eq!(back, full);
    // Copy semantics: the info is a plain value snapshot.
    let copied = full;
    assert_eq!(copied.total_messages, 30);
}

#[test]
fn rendered_image_sources_and_anchors_use_snake_case_kind_tags() {
    let cases = vec![
        (
            RenderedImageSource::UserInput,
            serde_json::json!({"kind": "user_input"}),
        ),
        (
            RenderedImageSource::ToolResult {
                tool_name: "screenshot".into(),
            },
            serde_json::json!({"kind": "tool_result", "tool_name": "screenshot"}),
        ),
        (
            RenderedImageSource::Other {
                role: "system".into(),
            },
            serde_json::json!({"kind": "other", "role": "system"}),
        ),
    ];
    for (source, expected) in cases {
        assert_eq!(round_trip_value(&source), expected);
        let back: RenderedImageSource = serde_json::from_value(expected).unwrap();
        assert_eq!(back, source);
    }
    let anchors = vec![
        (
            RenderedImageAnchor::ToolCall { id: "c1".into() },
            serde_json::json!({"kind": "tool_call", "id": "c1"}),
        ),
        (
            RenderedImageAnchor::UserPrompt { ordinal: 3 },
            serde_json::json!({"kind": "user_prompt", "ordinal": 3}),
        ),
    ];
    for (anchor, expected) in anchors {
        assert_eq!(round_trip_value(&anchor), expected);
        let back: RenderedImageAnchor = serde_json::from_value(expected).unwrap();
        assert_eq!(back, anchor);
    }
}

#[test]
fn rendered_image_legacy_payload_without_anchor_parses() {
    let image: RenderedImage = serde_json::from_str(
        r#"{"media_type":"image/png","data":"aGk=","label":null,"source":{"kind":"user_input"}}"#,
    )
    .unwrap();
    assert_eq!(image.anchor, None);
    assert_eq!(image.label, None);
    let value = round_trip_value(&image);
    assert!(value.get("anchor").is_none(), "got {value}");
}

#[test]
fn session_status_display_icon_and_detail_cover_every_variant() {
    let cases: Vec<(SessionStatus, &str, Option<&str>)> = vec![
        (SessionStatus::Active, "active", None),
        (SessionStatus::Closed, "closed", None),
        (
            SessionStatus::Crashed {
                message: Some("killed".into()),
            },
            "crashed",
            Some("killed"),
        ),
        (SessionStatus::Crashed { message: None }, "crashed", None),
        (SessionStatus::Reloaded, "reloaded", None),
        (SessionStatus::Compacted, "compacted", None),
        (SessionStatus::RateLimited, "rate limited", None),
        (
            SessionStatus::Error {
                message: "boom".into(),
            },
            "error",
            Some("boom"),
        ),
    ];
    let mut icons = std::collections::HashSet::new();
    for (status, display, detail) in cases {
        assert_eq!(status.display(), display);
        assert_eq!(status.detail(), detail);
        assert!(!status.icon().is_empty());
        icons.insert(status.icon());
        let back: SessionStatus = serde_json::from_value(round_trip_value(&status)).unwrap();
        assert_eq!(back, status);
    }
    // Distinct glyph per status family (crashed-with/without message share one).
    assert_eq!(icons.len(), 7);
    assert_eq!(SessionStatus::default(), SessionStatus::Active);
}

#[test]
fn improve_mode_aliases_parse_and_canonical_names_serialize() {
    for (wire, mode) in [
        ("improve_run", SessionImproveMode::ImproveRun),
        ("run", SessionImproveMode::ImproveRun),
        ("improve_plan", SessionImproveMode::ImprovePlan),
        ("plan", SessionImproveMode::ImprovePlan),
        ("refactor_run", SessionImproveMode::RefactorRun),
        ("refactor_plan", SessionImproveMode::RefactorPlan),
    ] {
        let parsed: SessionImproveMode =
            serde_json::from_value(serde_json::Value::String(wire.into())).unwrap();
        assert_eq!(parsed, mode, "wire {wire}");
    }
    assert_eq!(
        round_trip_value(&SessionImproveMode::ImproveRun),
        "improve_run"
    );
    assert_eq!(
        round_trip_value(&SessionImproveMode::ImprovePlan),
        "improve_plan"
    );
    assert!(serde_json::from_str::<SessionImproveMode>(r#""turbo""#).is_err());
}

#[test]
fn env_snapshot_and_git_state_round_trip_unicode_paths() {
    let snapshot = EnvSnapshot {
        captured_at: chrono::Utc::now(),
        reason: "startup ✓".into(),
        session_id: "session_fox_1".into(),
        working_dir: Some("/home/üser/проект".into()),
        provider: "example".into(),
        model: "model-x".into(),
        alphacode_version: "1.2.3".into(),
        alphacode_git_hash: Some("abc123".into()),
        alphacode_git_dirty: Some(true),
        os: "linux".into(),
        arch: "x86_64".into(),
        pid: 4242,
        is_selfdev: false,
        is_debug: true,
        is_canary: false,
        testing_build: None,
        working_git: Some(GitState {
            root: "/home/üser/проект".into(),
            head: Some("deadbeef".into()),
            branch: Some("feat/日本語".into()),
            dirty: None,
        }),
    };
    let back: EnvSnapshot = serde_json::from_value(round_trip_value(&snapshot)).unwrap();
    assert_eq!(back.session_id, snapshot.session_id);
    assert_eq!(back.pid, 4242);
    assert!(back.is_debug);
    let git = back.working_git.unwrap();
    assert_eq!(git.branch.as_deref(), Some("feat/日本語"));
    assert_eq!(git.dirty, None);
    assert_eq!(back.captured_at, snapshot.captured_at);
}

#[test]
fn stored_memory_injection_omits_empty_optionals_and_defaults_legacy() {
    let injection = StoredMemoryInjection {
        summary: "recalled 2".into(),
        content: "fact one\nfact two".into(),
        count: 2,
        memory_ids: Vec::new(),
        age_ms: None,
        before_message: None,
        timestamp: chrono::Utc::now(),
    };
    let value = round_trip_value(&injection);
    for omitted in ["memory_ids", "age_ms", "before_message"] {
        assert!(value.get(omitted).is_none(), "{omitted} in {value}");
    }
    let back: StoredMemoryInjection = serde_json::from_value(value).unwrap();
    assert_eq!(back.count, 2);
    assert!(back.memory_ids.is_empty());

    let populated = StoredMemoryInjection {
        memory_ids: vec!["m1".into(), "m2".into()],
        age_ms: Some(99),
        before_message: Some(7),
        ..injection
    };
    let back: StoredMemoryInjection = serde_json::from_value(round_trip_value(&populated)).unwrap();
    assert_eq!(back.memory_ids, vec!["m1", "m2"]);
    assert_eq!(back.age_ms, Some(99));
    assert_eq!(back.before_message, Some(7));
}

#[test]
fn stored_message_round_trips_every_content_block_kind() {
    let message = stored(
        "msg-1",
        Role::Assistant,
        vec![
            ContentBlock::Text {
                text: "hello".into(),
                cache_control: Some(CacheControl::ephemeral(Some("5m".into()))),
            },
            ContentBlock::Reasoning {
                text: "thinking".into(),
            },
            ContentBlock::ReasoningTrace {
                text: "trace".into(),
            },
            ContentBlock::AnthropicThinking {
                thinking: "signed".into(),
                signature: "sig".into(),
            },
            ContentBlock::OpenAIReasoning {
                id: "r1".into(),
                summary: vec!["s1".into()],
                encrypted_content: Some("enc".into()),
                status: Some("completed".into()),
            },
            ContentBlock::ToolUse {
                id: "call-1".into(),
                name: "read".into(),
                input: serde_json::json!({"path": "a.rs"}),
                thought_signature: Some("ts".into()),
            },
            ContentBlock::ToolResult {
                tool_use_id: "call-1".into(),
                content: "file body".into(),
                is_error: Some(false),
            },
            ContentBlock::Image {
                media_type: "image/png".into(),
                data: "aGk=".into(),
            },
            ContentBlock::OpenAICompaction {
                encrypted_content: "blob".into(),
            },
        ],
    );
    let value = round_trip_value(&message);
    let kinds: Vec<&str> = value["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|block| block["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        vec![
            "text",
            "reasoning",
            "reasoning_trace",
            "anthropic_thinking",
            "open_a_i_reasoning",
            "tool_use",
            "tool_result",
            "image",
            "open_a_i_compaction",
        ]
    );
    let back: StoredMessage = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(round_trip_value(&back), value);
}

#[test]
fn stored_message_unknown_block_and_role_degrade_instead_of_failing() {
    // A newer build's block/role must not make the whole snapshot unparseable.
    let parsed: StoredMessage = serde_json::from_str(
        r#"{"id":"m1","role":"future_role","content":[
            {"type":"hologram","payload":1},
            {"type":"text","text":"kept"}
        ]}"#,
    )
    .unwrap();
    assert_eq!(parsed.role, Role::Unknown);
    assert_eq!(parsed.content.len(), 2);
    assert!(matches!(parsed.content[0], ContentBlock::Unknown));
    assert_eq!(parsed.content_preview(), "kept");
}

#[test]
fn stored_message_unicode_nul_and_controls_survive_round_trip() {
    let tricky =
        "emoji 🦊 RTL مرحبا combining e\u{301} nul\u{0} bell\u{7} esc\u{1b}[0m \"quote\" \\ slash";
    let message = stored("m-unicode", Role::User, vec![text_block(tricky)]);
    let json = serde_json::to_string(&message).unwrap();
    assert!(
        !json.contains('\u{0}'),
        "raw NUL must be escaped on the wire"
    );
    assert!(json.contains("\\u0000"), "got {json}");
    let back: StoredMessage = serde_json::from_str(&json).unwrap();
    match &back.content[0] {
        ContentBlock::Text { text, .. } => assert_eq!(text, tricky),
        other => panic!("expected text block, got {other:?}"),
    }
}

#[test]
fn stored_message_large_payload_round_trips_intact() {
    let body = "0123456789abcdef".repeat(64 * 1024); // 1 MiB
    let message = stored(
        "m-big",
        Role::User,
        vec![ContentBlock::ToolResult {
            tool_use_id: "call-big".into(),
            content: body.clone(),
            is_error: None,
        }],
    );
    let json = serde_json::to_vec(&message).unwrap();
    assert!(json.len() > body.len());
    let back: StoredMessage = serde_json::from_slice(&json).unwrap();
    match &back.content[0] {
        ContentBlock::ToolResult { content, .. } => {
            assert_eq!(content.len(), body.len());
            assert_eq!(content, &body);
        }
        other => panic!("expected tool result, got {other:?}"),
    }
}

#[test]
fn stored_message_to_message_preserves_provider_fields_only() {
    let stamp = chrono::Utc::now();
    let mut message = stored("m2", Role::Assistant, vec![text_block("answer")]);
    message.timestamp = Some(stamp);
    message.tool_duration_ms = Some(1234);
    message.display_role = Some(StoredDisplayRole::BackgroundTask);
    let provider = message.to_message();
    assert_eq!(provider.role, Role::Assistant);
    assert_eq!(provider.timestamp, Some(stamp));
    assert_eq!(provider.tool_duration_ms, Some(1234));
    assert_eq!(provider.content.len(), 1);
    // Mutating the provider copy does not alias the stored message.
    let mut provider = provider;
    provider.content.clear();
    assert_eq!(message.content.len(), 1);
}

#[test]
fn content_preview_prefers_first_nonempty_text_and_flattens_newlines() {
    let message = stored(
        "m",
        Role::User,
        vec![
            text_block("   \n\t "),
            text_block("  first line\nsecond line  "),
            text_block("later"),
        ],
    );
    assert_eq!(message.content_preview(), "first line second line");
}

#[test]
fn content_preview_labels_tool_use_and_tool_result() {
    let use_msg = stored(
        "m",
        Role::Assistant,
        vec![ContentBlock::ToolUse {
            id: "c".into(),
            name: "grep".into(),
            input: serde_json::json!({}),
            thought_signature: None,
        }],
    );
    assert_eq!(use_msg.content_preview(), "[tool: grep]");

    let result_msg = stored(
        "m",
        Role::User,
        vec![ContentBlock::ToolResult {
            tool_use_id: "c".into(),
            content: "line one\nline two".into(),
            is_error: Some(true),
        }],
    );
    assert_eq!(result_msg.content_preview(), "[result: line one line two]");
}

#[test]
fn content_preview_falls_back_to_empty_marker() {
    for content in [
        Vec::new(),
        vec![text_block("   ")],
        vec![ContentBlock::Image {
            media_type: "image/png".into(),
            data: "aGk=".into(),
        }],
        vec![ContentBlock::Reasoning {
            text: "hidden".into(),
        }],
        vec![ContentBlock::ToolResult {
            tool_use_id: "c".into(),
            content: "  \n ".into(),
            is_error: None,
        }],
    ] {
        let message = stored("m", Role::User, content);
        assert_eq!(message.content_preview(), "(empty)");
    }
    // An empty tool result does not mask a later text block.
    let message = stored(
        "m",
        Role::User,
        vec![
            ContentBlock::ToolResult {
                tool_use_id: "c".into(),
                content: String::new(),
                is_error: None,
            },
            text_block("after"),
        ],
    );
    assert_eq!(message.content_preview(), "after");
}

#[test]
fn stored_token_usage_and_compaction_state_omission_and_legacy_defaults() {
    let usage = StoredTokenUsage {
        input_tokens: 10,
        output_tokens: 20,
        cache_read_input_tokens: None,
        cache_creation_input_tokens: Some(3),
    };
    let value = round_trip_value(&usage);
    assert!(value.get("cache_read_input_tokens").is_none());
    assert_eq!(value["cache_creation_input_tokens"], 3);
    let legacy: StoredTokenUsage =
        serde_json::from_str(r#"{"input_tokens":1,"output_tokens":2}"#).unwrap();
    assert_eq!(legacy.cache_read_input_tokens, None);
    assert_eq!(legacy.cache_creation_input_tokens, None);

    let compaction = StoredCompactionState {
        summary_text: "summary".into(),
        openai_encrypted_content: None,
        covers_up_to_turn: 12,
        original_turn_count: 40,
        compacted_count: 25,
    };
    let value = round_trip_value(&compaction);
    assert!(value.get("openai_encrypted_content").is_none());
    let back: StoredCompactionState = serde_json::from_value(value).unwrap();
    assert_eq!(back, compaction);
    // u64 token counts keep full range on the wire.
    let big: StoredTokenUsage =
        serde_json::from_str(r#"{"input_tokens":18446744073709551615,"output_tokens":0}"#).unwrap();
    assert_eq!(big.input_tokens, u64::MAX);
}

#[test]
fn stored_display_role_wire_names_are_snake_case() {
    assert_eq!(round_trip_value(&StoredDisplayRole::System), "system");
    assert_eq!(
        round_trip_value(&StoredDisplayRole::BackgroundTask),
        "background_task"
    );
    let parsed: StoredDisplayRole = serde_json::from_str(r#""background_task""#).unwrap();
    assert_eq!(parsed, StoredDisplayRole::BackgroundTask);
    assert!(serde_json::from_str::<StoredDisplayRole>(r#""user""#).is_err());
}

#[test]
fn search_query_profile_tokenizes_digits_unicode_and_duplicates() {
    let profile = SessionSearchQueryProfile::new("  Fix fix FIX, error-42 in 日本語 module! ");
    assert_eq!(
        profile.normalized,
        "fix fix fix, error-42 in 日本語 module!"
    );
    assert_eq!(
        profile.terms,
        vec!["fix", "error", "42", "日本語", "module"]
    );
    assert!(profile.is_actionable());
    assert!(!profile.is_empty());

    // Single letters are dropped, single digits are kept.
    assert_eq!(tokenize_session_search_query("a b 7 x"), vec!["7"]);
    // Underscores and dots are separators.
    assert_eq!(
        tokenize_session_search_query("session_search.rs"),
        vec!["session", "search", "rs"]
    );
    let blank = SessionSearchQueryProfile::new("   ");
    assert!(blank.is_empty());
    assert!(!blank.is_actionable());
}

#[test]
fn minimum_term_matches_table_is_monotone_and_bounded() {
    let table: Vec<usize> = (0..=10).map(minimum_session_search_term_matches).collect();
    assert_eq!(table, vec![0, 1, 2, 2, 2, 2, 3, 3, 3, 3, 3]);
    for window in table.windows(2) {
        assert!(window[1] >= window[0]);
    }
    for (count, minimum) in table.iter().enumerate() {
        assert!(*minimum <= count.max(1) || count == 0);
    }
}

#[test]
fn stop_word_set_covers_function_words_only() {
    for word in ["the", "and", "with", "your", "how", "i"] {
        assert!(is_session_search_stop_word(word), "{word}");
    }
    for word in ["needle", "error", "session", "fix", ""] {
        assert!(!is_session_search_stop_word(word), "{word}");
    }
}

#[test]
fn score_match_exact_phrase_beats_scattered_terms() {
    let query = SessionSearchQueryProfile::new("alpha beta gamma");
    let exact = score_session_search_text_match("prefix alpha beta gamma suffix", &query)
        .expect("exact phrase matches");
    let scattered = score_session_search_text_match("gamma first, then alpha, later beta", &query)
        .expect("all terms present");
    assert!(exact.exact_match);
    assert!(!scattered.exact_match);
    assert_eq!(exact.matched_terms.len(), 3);
    assert!(
        exact.score > scattered.score,
        "{} vs {}",
        exact.score,
        scattered.score
    );
    assert!(exact.snippet.contains("alpha beta gamma"));
}

#[test]
fn score_match_rejects_below_minimum_and_empty_queries() {
    let query = SessionSearchQueryProfile::new("alpha beta gamma delta");
    assert_eq!(query.min_term_matches, 2);
    assert!(score_session_search_text_match("only alpha here", &query).is_none());
    assert!(score_session_search_text_match("", &query).is_none());
    let empty = SessionSearchQueryProfile::new("the and of");
    assert!(score_session_search_text_match("the and of", &empty).is_none());
    // Two of four terms is enough even without the exact phrase.
    let partial = score_session_search_text_match("delta then alpha", &query).unwrap();
    assert_eq!(partial.matched_terms.len(), 2);
}

#[test]
fn raw_search_handles_binary_garbage_and_non_ascii_queries() {
    let ascii = SessionSearchQueryProfile::new("Needle");
    assert!(session_search_raw_matches_query(
        b"\xff\x00\xfe NEEDLE \x80",
        &ascii
    ));
    assert!(!session_search_raw_matches_query(b"\xff\x00\xfe", &ascii));
    assert!(!session_search_raw_matches_query(b"", &ascii));

    let unicode = SessionSearchQueryProfile::new("日本語");
    assert!(session_search_raw_matches_query(
        "前 日本語 後".as_bytes(),
        &unicode
    ));
    // Invalid UTF-8 cannot satisfy a non-ASCII query.
    assert!(!session_search_raw_matches_query(b"\xff\xfe\xfd", &unicode));

    let empty = SessionSearchQueryProfile::new("");
    assert!(!session_search_raw_matches_query(b"anything", &empty));
    assert!(!session_search_path_matches_query("/tmp/anything", &empty));
}

#[test]
fn working_dir_match_normalizes_separators_case_and_trailing_slash() {
    assert!(session_search_working_dir_matches(
        r"C:\Work\Project\Sub",
        "c:/work/project/"
    ));
    assert!(session_search_working_dir_matches("/a/b", ""));
    assert!(session_search_working_dir_matches("/a/b", "   "));
    // A path-like filter must match on a boundary, not as a substring.
    assert!(!session_search_working_dir_matches("/a/bc", "/a/b"));
    assert!(!session_search_working_dir_matches("/x/a/b", "/a/b"));
    // A bare fragment falls back to substring matching.
    assert!(session_search_working_dir_matches("/x/alpha-beta", "alpha"));
    assert_eq!(
        normalize_path_for_session_search_match(r"  A\B\C/ "),
        "a/b/c"
    );
    assert_eq!(normalize_path_for_session_search_match("///"), "");
}

#[test]
fn title_truncation_counts_chars_not_bytes() {
    assert_eq!(
        session_search_truncate_title_text("日本語タイトル", 4),
        "日本語…"
    );
    assert_eq!(session_search_truncate_title_text("exact", 5), "exact");
    assert_eq!(
        session_search_truncate_title_text("  padded  ", 10),
        "padded"
    );
    assert_eq!(session_search_truncate_title_text("abc", 1), "…");
    assert_eq!(session_search_truncate_title_text("abc", 0), "…");
    assert_eq!(session_search_truncate_title_text("", 0), "");
    assert_eq!(session_search_truncate_title_text("🦊🦊🦊", 2), "🦊…");
}

#[test]
fn field_and_datetime_filters_have_inclusive_boundaries() {
    assert!(session_search_field_filter_matches(None, None));
    assert!(session_search_field_filter_matches(Some("anything"), None));
    assert!(!session_search_field_filter_matches(None, Some("x")));
    assert!(session_search_field_filter_matches(
        Some("Model-X"),
        Some("model-x")
    ));
    // The filter itself is expected pre-lowercased by callers.
    assert!(!session_search_field_filter_matches(
        Some("Model-X"),
        Some("MODEL")
    ));

    let at = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
    let before = at - chrono::Duration::seconds(1);
    let after = at + chrono::Duration::seconds(1);
    assert!(session_search_datetime_matches(at, Some(at), Some(at)));
    assert!(session_search_datetime_matches(at, None, None));
    assert!(!session_search_datetime_matches(at, Some(after), None));
    assert!(!session_search_datetime_matches(at, None, Some(before)));
    assert_eq!(session_search_format_datetime(at), "2023-11-14T22:13:20Z");
}

#[test]
fn matched_terms_rendering_caps_at_eight() {
    assert_eq!(
        session_search_format_matched_terms(&[]),
        "matched exact phrase"
    );
    let eight: Vec<String> = (0..8).map(|i| format!("t{i}")).collect();
    let rendered = session_search_format_matched_terms(&eight);
    assert!(rendered.ends_with("`t7`"), "{rendered}");
    assert!(!rendered.contains("..."));
    let nine: Vec<String> = (0..9).map(|i| format!("t{i}")).collect();
    let rendered = session_search_format_matched_terms(&nine);
    assert!(rendered.ends_with(", ..."), "{rendered}");
    assert!(!rendered.contains("t8"), "{rendered}");
}

#[test]
fn markdown_code_block_fence_outgrows_longest_backtick_run() {
    assert_eq!(
        session_search_markdown_code_block("plain"),
        "```text\nplain\n```"
    );
    assert_eq!(
        session_search_markdown_code_block("a `` b"),
        "```text\na `` b\n```"
    );
    assert!(session_search_markdown_code_block("a ``` b").starts_with("````text\n"));
    assert!(session_search_markdown_code_block("`````").starts_with("``````text\n"));
    assert_eq!(longest_repeated_char_run("", '`'), 0);
    assert_eq!(longest_repeated_char_run("a``b```c`", '`'), 3);
    assert_eq!(longest_repeated_char_run("aaaa", 'a'), 4);
}

#[test]
fn snippet_extraction_marks_omitted_sides() {
    let query = SessionSearchQueryProfile::new("needle");
    let text = format!("{} needle {}", "word ".repeat(60), "tail ".repeat(60));
    let snippet = extract_session_search_snippet(&text, text.find("needle"), &query, 80);
    assert!(snippet.starts_with("..."), "{snippet}");
    assert!(snippet.ends_with("..."), "{snippet}");
    assert!(snippet.contains("needle"));

    // No anchor: plain head truncation by chars.
    let head = extract_session_search_snippet("日本語タイトルです", None, &query, 4);
    assert_eq!(head, "日本語タ");

    // Match at the very start needs no leading ellipsis.
    let at_start = extract_session_search_snippet("needle in a haystack", Some(0), &query, 280);
    assert_eq!(at_start, "needle in a haystack");
}

#[test]
fn contains_case_insensitive_bytes_boundary_cases() {
    assert!(contains_case_insensitive_bytes(b"abc", b""));
    assert!(contains_case_insensitive_bytes(b"", b""));
    assert!(!contains_case_insensitive_bytes(b"", b"a"));
    assert!(!contains_case_insensitive_bytes(b"ab", b"abc"));
    assert!(contains_case_insensitive_bytes(b"aBc", b"abc"));
    assert!(contains_case_insensitive_bytes(b"123", b"123"));
    assert!(!contains_case_insensitive_bytes(b"123", b"124"));
    // First-byte candidates that fail verification must not stop the scan.
    assert!(contains_case_insensitive_bytes(b"neneedle", b"needle"));
    assert!(contains_case_insensitive_bytes(b"NEEDLENEEDLE", b"needle"));
}

fn search_result() -> SessionSearchResult {
    SessionSearchResult {
        source: "alphacode".into(),
        session_id: "session_fox_1".into(),
        short_name: Some("fox".into()),
        title: Some("Fix the parser".into()),
        working_dir: Some("/work/project".into()),
        provider_key: Some("example".into()),
        model: Some("model-x".into()),
        updated_at: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
        kind: SessionSearchResultKind::Message,
        role: "user".into(),
        message_index: Some(4),
        message_id: Some("msg-5".into()),
        message_timestamp: None,
        snippet: "the needle line".into(),
        score: 9.5,
        matched_terms: vec!["needle".into()],
        exact_match: true,
        context: vec![SessionSearchContextLine {
            message_index: 3,
            role: "assistant".into(),
            timestamp: None,
            text: "before".into(),
        }],
    }
}

#[test]
fn format_search_results_renders_metadata_context_and_scan_summary() {
    let report = SessionSearchReport {
        results: vec![search_result()],
        scanned_alphacode_sessions: 12,
        candidate_alphacode_sessions: 3,
        scanned_external_sessions: 2,
        external_sources: vec!["other"],
        read_errors: 0,
        parse_errors: 1,
        truncated: true,
    };
    let options = SessionSearchRenderOptions {
        include_current: true,
        include_external: false,
        include_tools: false,
        include_system: true,
        max_per_session: 5,
        has_working_dir_filter: false,
    };
    let rendered = format_session_search_results(" needle ", &report, &options);
    assert!(
        rendered.contains("## Found 1 results for 'needle'"),
        "{rendered}"
    );
    assert!(rendered.contains("current session included"));
    assert!(rendered.contains("external sources hidden"));
    assert!(rendered.contains(
        "12 Alphacode sessions (3 candidates), 2 external sessions from other; scan truncated"
    ));
    assert!(rendered.contains("### Result 1 - fox"));
    assert!(rendered.contains("- Session ID: `session_fox_1`"));
    assert!(rendered.contains("- Title: Fix the parser"));
    assert!(rendered.contains("message #5 (user), id `msg-5`"));
    assert!(rendered.contains("matched terms `needle`"));
    assert!(rendered.contains("the needle line"));
    assert!(rendered.contains("- #4 assistant"));
    assert_eq!(SessionSearchResultKind::Metadata.label(), "metadata");
    assert_eq!(SessionSearchResultKind::Message.label(), "message");
}

#[test]
fn format_search_no_results_hints_follow_options() {
    let all_on = SessionSearchRenderOptions {
        include_current: true,
        include_external: true,
        include_tools: true,
        include_system: true,
        max_per_session: 5,
        has_working_dir_filter: false,
    };
    let rendered = format_session_search_no_results("needle", &all_on);
    assert_eq!(rendered, "No results found for 'needle' in past sessions.");

    let restrictive = SessionSearchRenderOptions {
        include_current: false,
        include_external: false,
        include_tools: false,
        include_system: false,
        max_per_session: 5,
        has_working_dir_filter: true,
    };
    let rendered = format_session_search_no_results("needle", &restrictive);
    assert!(rendered.contains("include_current=true"), "{rendered}");
    assert!(rendered.contains("include_tools=true"), "{rendered}");
    assert!(rendered.contains("include_system=true"), "{rendered}");
    assert!(
        rendered.contains("working_dir filter may be too narrow"),
        "{rendered}"
    );
}

#[test]
fn search_report_default_is_empty_and_untruncated() {
    let report = SessionSearchReport::default();
    assert!(report.results.is_empty());
    assert_eq!(report.scanned_alphacode_sessions, 0);
    assert_eq!(report.read_errors, 0);
    assert_eq!(report.parse_errors, 0);
    assert!(!report.truncated);
}
