

/// Build a long single-message app and seed the render statics so the
/// history-anchor logic (which reads `last_total_wrapped_lines` /
/// `last_resolved_chat_scroll`) has a populated frame to work against.
fn anchor_test_app() -> (App, ratatui::Terminal<ratatui::backend::TestBackend>) {
    create_scroll_test_app(80, 25, 0, 60)
}

/// Build a session whose compacted prefix is large enough to actually truncate
/// (the render window only hides history past ~80 messages / >5 turns), with one
/// live prompt at the tail. Returns the app with the truncated window applied.
fn compacted_history_app_with_remaining(turns: usize) -> App {
    let mut app = create_test_app();
    for turn in 0..turns {
        app.session.add_message(
            crate::message::Role::User,
            vec![crate::message::ContentBlock::Text {
                text: format!("old prompt {turn}"),
                cache_control: None,
            }],
        );
        app.session.add_message(
            crate::message::Role::Assistant,
            vec![crate::message::ContentBlock::Text {
                text: format!("old response {turn}"),
                cache_control: None,
            }],
        );
    }
    app.session.add_message(
        crate::message::Role::User,
        vec![crate::message::ContentBlock::Text {
            text: "current prompt".to_string(),
            cache_control: None,
        }],
    );
    let compacted_count = turns * 2;
    app.session.compaction = Some(crate::session::StoredCompactionState {
        summary_text: "older turns".to_string(),
        openai_encrypted_content: None,
        covers_up_to_turn: turns,
        original_turn_count: turns,
        compacted_count,
    });

    let (rendered_messages, _images, _info) =
        crate::session::render_messages_and_images_with_compacted_history(&app.session, 0);
    let rendered = rendered_messages
        .into_iter()
        .map(|msg| DisplayMessage {
            role: msg.role,
            content: msg.content,
            tool_calls: msg.tool_calls,
            duration_secs: None,
            title: None,
            tool_data: msg.tool_data,
        })
        .collect();
    app.replace_display_messages(rendered);
    app
}

/// Return the first non-empty rendered line of the chat viewport, used as a
/// proxy for "where the viewport is anchored". If a scroll notch moves the
/// view, this string must change.
fn first_visible_content_line(text: &str) -> String {
    text.lines()
        .map(|l| l.trim())
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_string()
}

#[cfg(test)]
#[path = "../tests_input_scroll.rs"]
mod input_scroll_tests;

#[path = "scroll_copy_03/session_lifecycle.rs"]
mod scroll_copy_03_session_lifecycle;

#[path = "scroll_copy_03/rendering_and_navigation.rs"]
mod scroll_copy_03_rendering_and_navigation;

#[path = "scroll_copy_03/model_selection.rs"]
mod scroll_copy_03_model_selection;

#[path = "scroll_copy_03/input_and_commands.rs"]
mod scroll_copy_03_input_and_commands;

#[path = "scroll_copy_03/task_coordination.rs"]
mod scroll_copy_03_task_coordination;
