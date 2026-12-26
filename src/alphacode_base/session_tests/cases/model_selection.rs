//! Model selection regression scenarios.
use super::*;

#[test]
fn derive_session_provider_key_prefers_runtime_identity_over_transport() {
    let _lock = lock_env();
    let _runtime = EnvVarGuard::set("ALPHACODE_RUNTIME_PROVIDER", "azure-openai");
    let _namespace = EnvVarGuard::set("ALPHACODE_OPENROUTER_CACHE_NAMESPACE", "azure-cache");
    let _active = EnvVarGuard::set("ALPHACODE_ACTIVE_PROVIDER", "openrouter");

    assert_eq!(
        derive_session_provider_key("openrouter").as_deref(),
        Some("azure-openai")
    );
}

#[test]
fn derive_session_provider_key_falls_back_to_openrouter_namespace() {
    let _lock = lock_env();
    let _runtime = EnvVarGuard::remove("ALPHACODE_RUNTIME_PROVIDER");
    let _namespace = EnvVarGuard::set("ALPHACODE_OPENROUTER_CACHE_NAMESPACE", "azure-openai");
    let _active = EnvVarGuard::set("ALPHACODE_ACTIVE_PROVIDER", "openrouter");

    assert_eq!(
        derive_session_provider_key("openrouter").as_deref(),
        Some("azure-openai")
    );
}

#[test]
fn derive_session_provider_key_keeps_openai_compatible_profile_namespace() {
    let _lock = lock_env();
    let _runtime = EnvVarGuard::set("ALPHACODE_RUNTIME_PROVIDER", "openai-compatible");
    let _namespace = EnvVarGuard::set("ALPHACODE_OPENROUTER_CACHE_NAMESPACE", "zai");
    let _active = EnvVarGuard::set("ALPHACODE_ACTIVE_PROVIDER", "openrouter");

    assert_eq!(
        derive_session_provider_key("openrouter").as_deref(),
        Some("zai")
    );
}

#[test]
fn test_debug_memory_profile_reports_messages_and_provider_cache() {
    let mut session = Session::create_with_id(
        "session_memory_profile_test".to_string(),
        None,
        Some("Memory profile".to_string()),
    );
    session.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "hello world".to_string(),
            cache_control: None,
        }],
    );
    session.add_message(
        Role::Assistant,
        vec![
            ContentBlock::ToolUse {
                id: "tool_1".to_string(),
                name: "bash".to_string(),
                input: serde_json::json!({"command": "echo hi"}),
                thought_signature: None,
            },
            ContentBlock::ToolResult {
                tool_use_id: "tool_1".to_string(),
                content: "hi".to_string(),
                is_error: None,
            },
        ],
    );

    session.compaction = Some(StoredCompactionState {
        summary_text: "summary".to_string(),
        openai_encrypted_content: None,
        covers_up_to_turn: 7,
        original_turn_count: 9,
        compacted_count: 7,
    });

    let _ = session.provider_messages();
    let profile = session.debug_memory_profile();

    assert_eq!(profile["messages"]["count"], 2);
    assert_eq!(profile["messages"]["memory"]["text_blocks"], 1);
    assert_eq!(profile["messages"]["memory"]["tool_use_blocks"], 1);
    assert_eq!(profile["messages"]["memory"]["tool_result_blocks"], 1);
    assert!(profile["messages"]["json_bytes"].as_u64().unwrap_or(0) > 0);
    assert_eq!(profile["provider_messages_cache"]["count"], 2);
    assert_eq!(profile["compaction"]["present"], true);
    assert_eq!(profile["compaction"]["covers_up_to_turn"], 7);
    assert_eq!(profile["compaction"]["original_turn_count"], 9);
    assert_eq!(profile["compaction"]["compacted_count"], 7);
    assert!(
        profile["provider_messages_cache"]["json_bytes"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );
}

#[test]
fn released_provider_message_cache_rebuilds_from_canonical_history() {
    let mut session = Session::create_with_id(
        "session_provider_cache_release_test".to_string(),
        None,
        Some("Provider cache release".to_string()),
    );
    session.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "large derived payload".repeat(1024),
            cache_control: None,
        }],
    );

    let before = session.provider_messages().to_vec();
    assert_eq!(before.len(), 1);
    assert_eq!(
        session.debug_memory_profile()["provider_messages_cache"]["count"],
        1
    );

    session.release_provider_messages_cache();
    let released = session.debug_memory_profile();
    assert_eq!(released["provider_messages_cache"]["count"], 0);
    assert_eq!(released["provider_messages_cache"]["json_bytes"], 0);

    let rebuilt = session.provider_messages();
    assert_eq!(rebuilt.len(), 1);
    assert_eq!(
        serde_json::to_value(rebuilt).unwrap(),
        serde_json::to_value(before).unwrap()
    );
}

#[test]
fn provider_cache_rebuild_does_not_accumulate_memory_counters() {
    let mut session =
        Session::create_with_id("session_cache_rebuild_counters".to_string(), None, None);
    for text in ["first", "second"] {
        session.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: text.to_string(),
                cache_control: None,
            }],
        );
    }
    let _ = session.provider_messages();
    let original = session.memory_profile_snapshot();
    for _ in 0..3 {
        session.release_provider_messages_cache();
        let _ = session.provider_messages();
        let rebuilt = session.memory_profile_snapshot();
        assert_eq!(
            rebuilt.provider_cache_message_count,
            original.provider_cache_message_count
        );
        assert_eq!(
            rebuilt.provider_cache_json_bytes,
            original.provider_cache_json_bytes
        );
    }

    // Truncation invalidates the full cache, including its memory counters.
    session.truncate_messages(1);
    let expected = session.messages_for_provider_uncached();
    let expected_bytes = crate::process_memory::estimate_json_bytes(&expected[0]);
    // Refresh accounting while the old derived cache is still present. A
    // rebuild must replace those counters, rather than add to them.
    let _ = session.memory_profile_snapshot();
    let _ = session.provider_messages();
    let rebuilt = session.memory_profile_snapshot();
    assert_eq!(rebuilt.provider_cache_message_count, 1);
    assert_eq!(rebuilt.provider_cache_json_bytes, expected_bytes);
}

#[test]
fn test_save_persists_provider_key() -> Result<()> {
    let _env_lock = lock_env();
    let temp_home = tempfile::Builder::new()
        .prefix("alphacode-session-provider-key-save-test-")
        .tempdir()
        .map_err(|e| anyhow!(e))?;
    let _home = EnvVarGuard::set("ALPHACODE_HOME", temp_home.path().as_os_str());

    let mut session = Session::create_with_id(
        "session_provider_key_persist_test".to_string(),
        None,
        Some("provider key persistence test".to_string()),
    );
    session.provider_key = Some("opencode".to_string());
    session.model = Some("anthropic/claude-sonnet-4".to_string());

    session.save()?;

    let loaded = Session::load("session_provider_key_persist_test")?;
    assert_eq!(loaded.provider_key.as_deref(), Some("opencode"));
    assert_eq!(loaded.model.as_deref(), Some("anthropic/claude-sonnet-4"));
    Ok(())
}

#[test]
fn test_save_persists_reasoning_effort() -> Result<()> {
    let _env_lock = lock_env();
    let temp_home = tempfile::Builder::new()
        .prefix("alphacode-session-reasoning-effort-save-test-")
        .tempdir()
        .map_err(|e| anyhow!(e))?;
    let _home = EnvVarGuard::set("ALPHACODE_HOME", temp_home.path().as_os_str());

    let mut session = Session::create_with_id(
        "session_reasoning_effort_persist_test".to_string(),
        None,
        Some("reasoning effort persistence test".to_string()),
    );
    session.model = Some("gpt-5.4".to_string());
    session.reasoning_effort = Some("xhigh".to_string());
    // The language pin must survive save/load (and compaction) or narration
    // re-anchors on the summary's language.
    session.output_language = Some("en".to_string());

    session.save()?;

    let loaded = Session::load("session_reasoning_effort_persist_test")?;
    assert_eq!(loaded.model.as_deref(), Some("gpt-5.4"));
    assert_eq!(loaded.reasoning_effort.as_deref(), Some("xhigh"));
    assert_eq!(loaded.output_language.as_deref(), Some("en"));
    Ok(())
}

#[test]
fn fork_notice_is_model_visible_but_hidden_from_transcript() {
    let mut session = Session::create(None, None);
    session.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "original request".to_string(),
            cache_control: None,
        }],
    );

    session.append_fork_notice("session_parent_abc", "otter");

    let notice = session.messages.last().expect("fork notice appended");
    assert_eq!(notice.role, Role::User);
    assert_eq!(notice.display_role, Some(StoredDisplayRole::System));
    let text = notice.content_preview();
    assert!(text.contains("<system-reminder>"));
    assert!(text.contains("forked"));
    assert!(text.contains("session_parent_abc"));
    assert!(text.contains("otter"));

    // Model-visible: included in the provider message list.
    let provider_messages = session.messages_for_provider_uncached();
    assert!(
        provider_messages.iter().any(|message| {
            message.content.iter().any(|block| {
                matches!(
                    block,
                    ContentBlock::Text { text, .. } if text.contains("forked")
                )
            })
        }),
        "fork notice must reach the model"
    );

    // Transcript-hidden: not rendered as a visible user message.
    let (rendered, _) = render_messages_and_images(&session);
    assert!(
        !rendered
            .iter()
            .any(|message| message.role == "user" && message.content.contains("forked")),
        "fork notice must not render as a visible user message"
    );
}

/// C2 regression: releasing the provider-message cache must keep the
/// per-message prefix hashes.
///
/// The prefix hashes are what the client-side cache tracker compares against.
/// The previous implementation cleared them together with the message
/// bodies, so the next request rebuilt the whole hash chain (one JSON
/// serialization + hash per message) and the tracker could not distinguish a
/// real prefix change from a released cache.
#[test]
fn releasing_provider_messages_cache_preserves_prefix_hashes() {
    let mut session = Session::create_with_id(
        "session_release_preserves_prefix_hashes".to_string(),
        None,
        Some("Prefix hash retention".to_string()),
    );
    session.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "first".to_string(),
            cache_control: None,
        }],
    );
    session.add_message(
        Role::Assistant,
        vec![ContentBlock::Text {
            text: "second".to_string(),
            cache_control: None,
        }],
    );

    let hashes_before = session.provider_message_prefix_hashes().to_vec();
    assert_eq!(hashes_before.len(), 2, "sanity: both messages are hashed");

    session.release_provider_messages_cache();

    let hashes_after = session.provider_message_prefix_hashes().to_vec();
    assert_eq!(
        hashes_after, hashes_before,
        "releasing the message bodies must not invalidate the prefix hashes"
    );

    // The bodies must be rebuilt to exactly the same content.
    let rebuilt = session.provider_messages().to_vec();
    assert_eq!(rebuilt.len(), 2);
    assert_eq!(rebuilt[0].content.len(), 1);
    assert_eq!(rebuilt[1].content.len(), 1);
}
