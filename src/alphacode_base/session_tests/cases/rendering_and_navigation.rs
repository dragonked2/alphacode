//! Rendering and navigation regression scenarios.
use super::*;

#[test]
fn test_render_messages_honors_system_display_role_override() {
    let mut session = Session::create_with_id(
        "session_display_role_test".to_string(),
        None,
        Some("display role test".to_string()),
    );

    session.add_message_with_display_role(
        Role::User,
        vec![ContentBlock::Text {
            text: "[Background Task Completed]\nTask: abc123 (bash)".to_string(),
            cache_control: None,
        }],
        Some(StoredDisplayRole::System),
    );

    let rendered = render_messages(&session);
    assert_eq!(rendered.len(), 1);
    assert_eq!(rendered[0].role, "system");
    assert!(rendered[0].content.contains("Background Task Completed"));
}

#[test]
fn test_render_messages_renders_reasoning_before_answer_in_stored_order() {
    // Regression: providers persist the assistant turn as `[Text, ReasoningTrace,
    // ToolUse]` (see agent/turn_loops.rs push order). On resume/re-render the
    // reasoning must still appear *before* the answer text to match the live
    // streaming order, even though the Text block is stored first.
    use crate::alphacode_render_core::REASONING_SENTINEL;

    let _env_lock = lock_env();
    let _mode = EnvVarGuard::set("ALPHACODE_REASONING_DISPLAY", "full");
    crate::config::invalidate_config_cache();

    let mut session = Session::create_with_id(
        "session_render_reasoning_order_test".to_string(),
        None,
        Some("render reasoning order test".to_string()),
    );

    session.add_message(
        Role::Assistant,
        vec![
            ContentBlock::Text {
                text: "Here is the answer.".to_string(),
                cache_control: None,
            },
            ContentBlock::ReasoningTrace {
                text: "step one\nstep two".to_string(),
            },
        ],
    );

    let rendered = render_messages(&session);
    assert_eq!(rendered.len(), 1);
    let content = &rendered[0].content;
    assert!(
        content.contains(&format!("*{0}step one{0}*", REASONING_SENTINEL)),
        "expected reasoning markup, got: {content:?}"
    );
    assert!(content.contains("Here is the answer."));
    let reasoning_pos = content.find("step two").unwrap();
    let answer_pos = content.find("Here is the answer.").unwrap();
    assert!(
        reasoning_pos < answer_pos,
        "reasoning should precede the answer text even when stored after it: {content:?}"
    );
}

#[test]
fn test_render_messages_renders_persisted_reasoning() {
    use crate::alphacode_render_core::REASONING_SENTINEL;

    let _env_lock = lock_env();
    let _mode = EnvVarGuard::set("ALPHACODE_REASONING_DISPLAY", "full");
    crate::config::invalidate_config_cache();

    let mut session = Session::create_with_id(
        "session_render_reasoning_test".to_string(),
        None,
        Some("render reasoning test".to_string()),
    );

    session.add_message(
        Role::Assistant,
        vec![
            ContentBlock::ReasoningTrace {
                text: "step one\nstep two".to_string(),
            },
            ContentBlock::Text {
                text: "Here is the answer.".to_string(),
                cache_control: None,
            },
        ],
    );

    let rendered = render_messages(&session);
    assert_eq!(rendered.len(), 1);
    let content = &rendered[0].content;
    // Reasoning lines are rendered as dim/italic markup with the sentinel.
    assert!(
        content.contains(&format!("*{0}step one{0}*", REASONING_SENTINEL)),
        "expected reasoning markup, got: {content:?}"
    );
    assert!(
        content.contains(&format!("*{0}step two{0}*", REASONING_SENTINEL)),
        "expected reasoning markup, got: {content:?}"
    );
    // Answer text follows the reasoning block.
    assert!(content.contains("Here is the answer."));
    let reasoning_end = content.find("step two").unwrap();
    let answer_start = content.find("Here is the answer.").unwrap();
    assert!(
        reasoning_end < answer_start,
        "reasoning should precede the answer text: {content:?}"
    );
}

#[test]
fn test_render_messages_renders_legacy_reasoning_variant() {
    use crate::alphacode_render_core::REASONING_SENTINEL;

    let _env_lock = lock_env();
    let _mode = EnvVarGuard::set("ALPHACODE_REASONING_DISPLAY", "full");
    crate::config::invalidate_config_cache();

    let mut session = Session::create_with_id(
        "session_render_legacy_reasoning_test".to_string(),
        None,
        Some("render legacy reasoning test".to_string()),
    );

    session.add_message(
        Role::Assistant,
        vec![ContentBlock::Reasoning {
            text: "legacy thought".to_string(),
        }],
    );

    let rendered = render_messages(&session);
    assert_eq!(rendered.len(), 1);
    assert!(
        rendered[0]
            .content
            .contains(&format!("*{0}legacy thought{0}*", REASONING_SENTINEL)),
        "expected legacy reasoning markup, got: {:?}",
        rendered[0].content
    );
}

#[test]
fn test_render_messages_hides_persisted_reasoning_in_current_mode() {
    use crate::alphacode_render_core::REASONING_SENTINEL;

    let _env_lock = lock_env();
    let _mode = EnvVarGuard::set("ALPHACODE_REASONING_DISPLAY", "current");
    crate::config::invalidate_config_cache();

    let mut session = Session::create_with_id(
        "session_render_reasoning_current_test".to_string(),
        None,
        Some("render reasoning current test".to_string()),
    );

    session.add_message(
        Role::Assistant,
        vec![
            ContentBlock::ReasoningTrace {
                text: "step one\nstep two\nstep three".to_string(),
            },
            ContentBlock::Text {
                text: "Here is the answer.".to_string(),
                cache_control: None,
            },
        ],
    );

    let rendered = render_messages(&session);
    assert_eq!(rendered.len(), 1);
    let content = &rendered[0].content;
    // In `current` mode only the *live* reasoning block is ever shown; it streams
    // then is discarded once the model answers. Re-rendered history therefore
    // shows no past reasoning at all (no trace line, no lines, no sentinel).
    assert!(
        !content.contains(REASONING_SENTINEL),
        "no reasoning markup expected in current mode on reload: {content:?}"
    );
    assert!(
        !content.contains("step one")
            && !content.contains("step two")
            && !content.contains("thought"),
        "individual reasoning lines/trace must not be replayed in current mode: {content:?}"
    );
    // The answer text is preserved.
    assert!(content.contains("Here is the answer."));
}

#[test]
fn test_render_messages_hides_persisted_reasoning_in_off_mode() {
    use crate::alphacode_render_core::REASONING_SENTINEL;

    let _env_lock = lock_env();
    let _mode = EnvVarGuard::set("ALPHACODE_REASONING_DISPLAY", "off");
    crate::config::invalidate_config_cache();

    let mut session = Session::create_with_id(
        "session_render_reasoning_off_test".to_string(),
        None,
        Some("render reasoning off test".to_string()),
    );

    session.add_message(
        Role::Assistant,
        vec![
            ContentBlock::ReasoningTrace {
                text: "secret thought".to_string(),
            },
            ContentBlock::Text {
                text: "Here is the answer.".to_string(),
                cache_control: None,
            },
        ],
    );

    let rendered = render_messages(&session);
    assert_eq!(rendered.len(), 1);
    let content = &rendered[0].content;
    assert!(
        !content.contains(REASONING_SENTINEL) && !content.contains("secret thought"),
        "reasoning must be hidden entirely in off mode: {content:?}"
    );
    assert!(content.contains("Here is the answer."));
}

#[test]
fn test_render_messages_honors_background_task_display_role_override() {
    let mut session = Session::create_with_id(
        "session_background_task_role_test".to_string(),
        None,
        Some("background task role test".to_string()),
    );

    session.add_message_with_display_role(
            Role::User,
            vec![ContentBlock::Text {
                text: "**Background task** `abc123` · `bash` · ✓ completed · 7.1s · exit 0\n\n_No output captured._\n\n_Full output:_ `bg action=\"output\" task_id=\"abc123\"`".to_string(),
                cache_control: None,
            }],
            Some(StoredDisplayRole::BackgroundTask),
        );

    let rendered = render_messages(&session);
    assert_eq!(rendered.len(), 1);
    assert_eq!(rendered[0].role, "background_task");
    assert!(rendered[0].content.contains("**Background task**"));
}

#[test]
fn test_render_messages_hides_internal_system_reminders() {
    let mut session = Session::create_with_id(
        "session_hidden_system_reminder_test".to_string(),
        None,
        Some("hidden reminder test".to_string()),
    );

    assert!(session.ensure_initial_session_context_message());
    session.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "visible prompt".to_string(),
            cache_control: None,
        }],
    );

    let rendered = render_messages(&session);
    assert_eq!(rendered.len(), 1);
    assert_eq!(rendered[0].role, "user");
    assert_eq!(rendered[0].content, "visible prompt");
}

#[test]
fn test_render_messages_and_images_share_tool_resolution_and_labels() {
    let mut session = Session::create_with_id(
        "session_render_bundle_test".to_string(),
        None,
        Some("render bundle test".to_string()),
    );

    session.add_message(
        Role::Assistant,
        vec![
            ContentBlock::ToolUse {
                id: "tool_img_1".to_string(),
                name: "view_image".to_string(),
                input: serde_json::json!({"file_path": "/tmp/screenshot.png"}),
                thought_signature: None,
            },
            ContentBlock::ToolResult {
                tool_use_id: "tool_img_1".to_string(),
                content: "rendered image".to_string(),
                is_error: None,
            },
            ContentBlock::Image {
                media_type: "image/png".to_string(),
                data: "abcd".to_string(),
            },
            ContentBlock::Text {
                text: "[Attached image associated with the preceding tool result: screenshot.png]"
                    .to_string(),
                cache_control: None,
            },
        ],
    );

    let (rendered, images) = render_messages_and_images(&session);
    // The `[Attached image associated with the preceding tool result: ...]`
    // text block is synthetic image metadata, not a visible message. It must be
    // folded into the image label and never rendered as a (user) message,
    // otherwise it leaks out as a bogus "last prompt".
    assert_eq!(rendered.len(), 1);
    assert_eq!(rendered[0].role, "tool");
    assert_eq!(rendered[0].content, "rendered image");
    assert!(
        !rendered
            .iter()
            .any(|m| m.content.contains("Attached image associated")),
        "attached-image label must not render as its own message"
    );
    assert_eq!(
        rendered[0]
            .tool_data
            .as_ref()
            .map(|tool| tool.name.as_str()),
        Some("view_image")
    );

    assert_eq!(images.len(), 1);
    assert_eq!(images[0].label.as_deref(), Some("screenshot.png"));
    assert_eq!(images[0].media_type, "image/png");
    assert_eq!(
        images[0].source,
        RenderedImageSource::ToolResult {
            tool_name: "view_image".to_string(),
        }
    );
}

#[test]
fn test_render_images_anchors_tool_and_user_images() {
    let mut session = Session::create_with_id(
        "session_render_image_anchor_test".to_string(),
        None,
        Some("image anchor test".to_string()),
    );

    // Prompt 0 with a pasted image.
    session.add_message(
        Role::User,
        vec![
            ContentBlock::Image {
                media_type: "image/png".to_string(),
                data: "user-image-data".to_string(),
            },
            ContentBlock::Text {
                text: "look at this".to_string(),
                cache_control: None,
            },
        ],
    );
    // Assistant calls a tool.
    session.add_message(
        Role::Assistant,
        vec![ContentBlock::ToolUse {
            id: "tool-call-1".to_string(),
            name: "read".to_string(),
            input: serde_json::json!({"file_path": "shot.png"}),
            thought_signature: None,
        }],
    );
    // Tool result with an attached image.
    session.add_message(
        Role::User,
        vec![
            ContentBlock::ToolResult {
                tool_use_id: "tool-call-1".to_string(),
                content: "read image".to_string(),
                is_error: None,
            },
            ContentBlock::Image {
                media_type: "image/png".to_string(),
                data: "tool-image-data".to_string(),
            },
        ],
    );

    let (_, images) = render_messages_and_images(&session);
    assert_eq!(images.len(), 2);
    assert_eq!(
        images[0].anchor,
        Some(RenderedImageAnchor::UserPrompt { ordinal: 0 }),
        "pasted user image should anchor to its prompt"
    );
    assert_eq!(
        images[1].anchor,
        Some(RenderedImageAnchor::ToolCall {
            id: "tool-call-1".to_string()
        }),
        "tool image should anchor to its tool call"
    );
}

#[test]
fn test_render_images_attached_label_message_does_not_shift_prompt_ordinals() {
    let mut session = Session::create_with_id(
        "session_render_image_label_ordinal_test".to_string(),
        None,
        Some("image label ordinal test".to_string()),
    );

    // Tool flow that produces a labeled image: the synthetic label text message
    // must not count as a user prompt for anchoring.
    session.add_message(
        Role::Assistant,
        vec![ContentBlock::ToolUse {
            id: "tool-call-2".to_string(),
            name: "read".to_string(),
            input: serde_json::json!({"file_path": "shot.png"}),
            thought_signature: None,
        }],
    );
    session.add_message(
        Role::User,
        vec![
            ContentBlock::ToolResult {
                tool_use_id: "tool-call-2".to_string(),
                content: "read image".to_string(),
                is_error: None,
            },
            ContentBlock::Image {
                media_type: "image/png".to_string(),
                data: "tool-image-data".to_string(),
            },
            ContentBlock::Text {
                text: "[Attached image associated with the preceding tool result: shot.png]"
                    .to_string(),
                cache_control: None,
            },
        ],
    );
    // A real follow-up prompt with an image: must be ordinal 0 (first prompt).
    session.add_message(
        Role::User,
        vec![
            ContentBlock::Image {
                media_type: "image/png".to_string(),
                data: "second-user-image".to_string(),
            },
            ContentBlock::Text {
                text: "and this one".to_string(),
                cache_control: None,
            },
        ],
    );

    let (_, images) = render_messages_and_images(&session);
    assert_eq!(images.len(), 2);
    assert_eq!(images[0].label.as_deref(), Some("shot.png"));
    assert_eq!(
        images[1].anchor,
        Some(RenderedImageAnchor::UserPrompt { ordinal: 0 }),
        "label-only messages must not consume prompt ordinals"
    );
}

/// Issue #432: `/rewind N` must interpret N against the same numbered list the
/// TUI shows, even in tool-heavy sessions where stored user-role tool-result
/// messages vastly outnumber real prompts.
#[test]
fn test_rewind_targets_match_rendered_transcript_numbering() {
    let mut session = Session::create_with_id(
        "session_rewind_numbering_test".to_string(),
        None,
        Some("rewind numbering".to_string()),
    );

    // Turn 1: prompt, assistant tool call, tool result, assistant answer.
    session.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "prompt-1".to_string(),
            cache_control: None,
        }],
    );
    session.add_message(
        Role::Assistant,
        vec![ContentBlock::ToolUse {
            id: "tool_1".to_string(),
            name: "bash".to_string(),
            input: serde_json::json!({"command": "ls"}),
            thought_signature: None,
        }],
    );
    // Tool results are stored as user-role messages; the old index mapping
    // counted them as rewind targets even though the UI never numbers them.
    session.add_message(
        Role::User,
        vec![ContentBlock::ToolResult {
            tool_use_id: "tool_1".to_string(),
            content: "file-a file-b".to_string(),
            is_error: None,
        }],
    );
    session.add_message(
        Role::Assistant,
        vec![ContentBlock::Text {
            text: "answer-1".to_string(),
            cache_control: None,
        }],
    );

    // Turn 2: prompt + answer.
    session.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "prompt-2".to_string(),
            cache_control: None,
        }],
    );
    session.add_message(
        Role::Assistant,
        vec![ContentBlock::Text {
            text: "answer-2".to_string(),
            cache_control: None,
        }],
    );

    // The numbered /rewind list shows user/assistant transcript entries only:
    // 1 prompt-1, 2 answer-1, 3 prompt-2, 4 answer-2.
    let rendered_targets: Vec<String> = render_messages(&session)
        .into_iter()
        .filter(|m| matches!(m.role.as_str(), "user" | "assistant"))
        .map(|m| m.content)
        .collect();
    assert_eq!(
        rendered_targets,
        ["prompt-1", "answer-1", "prompt-2", "answer-2"]
    );

    let targets = session.rewind_target_stored_indices();
    assert_eq!(session.rewind_target_count(), 4);
    assert_eq!(targets.len(), 4);

    // Rewinding to entry 3 ("prompt-2") must keep everything through the
    // stored prompt-2 message (stored index 4 → len 5) and drop answer-2.
    assert_eq!(targets[2], 4);
    let mut rewound = session.clone();
    rewound.truncate_messages(targets[2] + 1);
    let remaining: Vec<String> = render_messages(&rewound)
        .into_iter()
        .filter(|m| matches!(m.role.as_str(), "user" | "assistant"))
        .map(|m| m.content)
        .collect();
    assert_eq!(remaining, ["prompt-1", "answer-1", "prompt-2"]);

    // The old stored-message mapping counted the tool result as target 3,
    // which would have chopped the transcript mid-turn (the #432 bug).
    assert_eq!(
        session.stored_len_for_visible_conversation_message(3),
        Some(3),
        "sanity: raw stored counting diverges, which is why rewind must not use it"
    );
}
