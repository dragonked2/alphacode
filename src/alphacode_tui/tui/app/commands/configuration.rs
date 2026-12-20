//! Configuration.
use super::*;

pub(in crate::alphacode_tui::tui::app) fn handle_dictation_command(
    app: &mut App,
    trimmed: &str,
) -> bool {
    if trimmed == "/dictate" || trimmed == "/dictation" {
        app.handle_dictation_trigger();
        return true;
    }

    if trimmed.starts_with("/dictate ") || trimmed.starts_with("/dictation ") {
        app.push_display_message(DisplayMessage::error(
            "Usage: /dictate\nConfigure [dictation] in ~/.alphacode/config.toml to customize command, mode, hotkey, and timeout."
                .to_string(),
        ));
        return true;
    }

    false
}

pub(in crate::alphacode_tui::tui::app) fn handle_computer_voice_command(
    app: &mut App,
    trimmed: &str,
) -> bool {
    if trimmed == "/computer-voice" || trimmed == "/desktop-voice" {
        app.handle_computer_dictation_trigger();
        return true;
    }
    if trimmed.starts_with("/computer-voice ") || trimmed.starts_with("/desktop-voice ") {
        app.push_display_message(DisplayMessage::error(
            "Usage: /computer-voice (start or stop configured push-to-talk dictation, then send the transcript as a desktop task)".to_string(),
        ));
        return true;
    }
    false
}

pub(super) fn alignment_label(centered: bool) -> &'static str {
    if centered { "centered" } else { "left-aligned" }
}

pub(super) fn alignment_status_notice(centered: bool) -> &'static str {
    if centered {
        "Layout: Centered"
    } else {
        "Layout: Left-aligned"
    }
}

pub(super) fn parse_alignment_value(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "centered" | "center" | "centre" | "on" => Some(true),
        "left" | "left-aligned" | "left_aligned" | "off" => Some(false),
        _ => None,
    }
}

pub(super) fn parse_on_off_value(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "on" | "compact" | "true" | "1" | "yes" | "enable" | "enabled" => Some(true),
        "off" | "full" | "false" | "0" | "no" | "disable" | "disabled" => Some(false),
        _ => None,
    }
}

pub(super) fn handle_compact_notifications_command(app: &mut App, trimmed: &str) -> bool {
    if trimmed != "/compact-notifications" && !trimmed.starts_with("/compact-notifications ") {
        return false;
    }

    let rest = trimmed
        .strip_prefix("/compact-notifications")
        .unwrap_or_default()
        .trim();

    if rest.is_empty() || matches!(rest, "show" | "status") {
        let current = crate::config::config().display.compact_notifications;
        app.push_display_message(DisplayMessage::system(format!(
            "Compact notifications are currently {}.\n\nWhen on, swarm/file-activity notifications collapse to a single line (path · summary) instead of the full multi-line card with diff preview.\n\nUse /compact-notifications on or /compact-notifications off to change it.",
            if current { "on" } else { "off" }
        )));
        return true;
    }

    let Some(enabled) = parse_on_off_value(rest) else {
        app.push_display_message(DisplayMessage::error(
            "Usage: /compact-notifications (show), /compact-notifications on, or /compact-notifications off".to_string(),
        ));
        return true;
    };

    app.set_status_notice(format!(
        "Compact notifications: {}",
        if enabled { "on" } else { "off" }
    ));
    match crate::config::Config::set_compact_notifications(enabled) {
        Ok(()) => app.push_display_message(DisplayMessage::system(format!(
            "Saved compact notifications: {}. Applied to this session immediately.",
            if enabled { "on" } else { "off" }
        ))),
        Err(error) => app.push_display_message(DisplayMessage::error(format!(
            "Applied compact notifications {} for this session, but failed to save it as the default: {}",
            if enabled { "on" } else { "off" },
            error
        ))),
    }

    true
}

pub(super) fn handle_tool_call_details_command(app: &mut App, trimmed: &str) -> bool {
    if trimmed != "/tool-call-details" && !trimmed.starts_with("/tool-call-details ") {
        return false;
    }

    let rest = trimmed
        .strip_prefix("/tool-call-details")
        .unwrap_or_default()
        .trim();

    if rest.is_empty() || matches!(rest, "show" | "status") {
        let current = crate::config::config().display.tool_call_details;
        app.push_display_message(DisplayMessage::system(format!(
            "Tool call details are currently {}.\n\nUse /tool-call-details on to show commands, paths, and bounded output previews. Use /tool-call-details off for compact tool rows. Shell failures show a short diagnostic preview in either mode. Use the shortcut beside a tool result to copy its retained output.",
            if current { "on" } else { "off" }
        )));
        return true;
    }

    let Some(enabled) = parse_on_off_value(rest) else {
        app.push_display_message(DisplayMessage::error(
            "Usage: /tool-call-details (show), /tool-call-details on, or /tool-call-details off"
                .to_string(),
        ));
        return true;
    };

    app.set_status_notice(format!(
        "Tool call details: {}",
        if enabled { "on" } else { "off" }
    ));
    match crate::config::Config::set_tool_call_details(enabled) {
        Ok(()) => app.push_display_message(DisplayMessage::system(format!(
            "Saved tool call details: {}. Applied to this session immediately.",
            if enabled { "on" } else { "off" }
        ))),
        Err(error) => app.push_display_message(DisplayMessage::error(format!(
            "Applied tool call details {} for this session, but failed to save it as the default: {}",
            if enabled { "on" } else { "off" },
            error
        ))),
    }

    true
}

pub(super) fn handle_show_alphagrep_output_command(app: &mut App, trimmed: &str) -> bool {
    if trimmed != "/show-alphagrep-output" && !trimmed.starts_with("/show-alphagrep-output ") {
        return false;
    }

    let rest = trimmed
        .strip_prefix("/show-alphagrep-output")
        .unwrap_or_default()
        .trim();

    if rest.is_empty() || matches!(rest, "show" | "status") {
        let current = crate::config::config().display.show_alphagrep_output;
        app.push_display_message(DisplayMessage::system(format!(
            "Show alphagrep output is currently {}.\n\nWhen on, the full alphagrep search results render inline in the transcript instead of just the one-line summary.\n\nUse /show-alphagrep-output on or /show-alphagrep-output off to change it.",
            if current { "on" } else { "off" }
        )));
        return true;
    }

    let Some(enabled) = parse_on_off_value(rest) else {
        app.push_display_message(DisplayMessage::error(
            "Usage: /show-alphagrep-output (show), /show-alphagrep-output on, or /show-alphagrep-output off".to_string(),
        ));
        return true;
    };

    app.set_status_notice(format!(
        "Show alphagrep output: {}",
        if enabled { "on" } else { "off" }
    ));
    match crate::config::Config::set_show_alphagrep_output(enabled) {
        Ok(()) => app.push_display_message(DisplayMessage::system(format!(
            "Saved show alphagrep output: {}. Applied to this session immediately.",
            if enabled { "on" } else { "off" }
        ))),
        Err(error) => app.push_display_message(DisplayMessage::error(format!(
            "Applied show alphagrep output {} for this session, but failed to save it as the default: {}",
            if enabled { "on" } else { "off" },
            error
        ))),
    }

    true
}

pub(super) fn handle_alignment_command(app: &mut App, trimmed: &str) -> bool {
    if !trimmed.starts_with("/alignment") {
        return false;
    }

    let rest = trimmed
        .strip_prefix("/alignment")
        .unwrap_or_default()
        .trim();

    if rest.is_empty() || matches!(rest, "show" | "status") {
        let saved = crate::config::Config::load().display.centered;
        app.push_display_message(DisplayMessage::system(format!(
            "Alignment is currently {}.\nSaved default: {}.\n\nUse /alignment centered or /alignment left to change it permanently, or press {} to toggle it for the current session.",
            alignment_label(app.centered),
            alignment_label(saved), crate::alphacode_tui_core::keybind::alt_chord("C")
        )));
        return true;
    }

    let Some(centered) = parse_alignment_value(rest) else {
        app.push_display_message(DisplayMessage::error(
            "Usage: /alignment (show), /alignment centered, or /alignment left".to_string(),
        ));
        return true;
    };

    app.set_centered(centered);
    app.set_status_notice(alignment_status_notice(centered));
    app.record_keybinding_slow(super::super::shortcut_hints::LearnableAction::Alignment);

    match crate::config::Config::set_display_centered(centered) {
        Ok(()) => app.push_display_message(DisplayMessage::system(format!(
            "Saved default alignment: {}. Applied to this session immediately.",
            alignment_label(centered)
        ))),
        Err(error) => app.push_display_message(DisplayMessage::error(format!(
            "Applied {} alignment for this session, but failed to save it as the default: {}",
            alignment_label(centered),
            error
        ))),
    }

    true
}

pub(super) fn handle_reasoning_display_command(app: &mut App, trimmed: &str) -> bool {
    if trimmed != "/reasoning"
        && !trimmed.starts_with("/reasoning ")
        && trimmed != "/thinking"
        && !trimmed.starts_with("/thinking ")
        && trimmed != "/thinking-display"
        && !trimmed.starts_with("/thinking-display ")
    {
        return false;
    }

    let rest = trimmed
        .strip_prefix("/thinking-display")
        .or_else(|| trimmed.strip_prefix("/reasoning"))
        .or_else(|| trimmed.strip_prefix("/thinking"))
        .unwrap_or_default()
        .trim();

    if rest.is_empty() || matches!(rest, "show" | "status") {
        let current = crate::config::config().display.reasoning_display();
        app.push_display_message(DisplayMessage::system(format!(
            "Thinking display is currently {}.\n\n\
             Modes:\n\
             • off - never show thinking text\n\
             • full - keep every thinking trace in the transcript\n\
             • current - show only the live thinking, then collapse it once a tool runs or the answer commits\n\n\
             Use /thinking-display <off|full|current> to change it. To change how hard the model thinks, use /effort.",
            current.label()
        )));
        return true;
    }

    let Some(mode) = crate::config::ReasoningDisplayMode::parse(rest) else {
        app.push_display_message(DisplayMessage::error(
            "Usage: /thinking-display (show), then off, full, or current".to_string(),
        ));
        return true;
    };

    app.set_status_notice(format!("Thinking display: {}", mode.label()));
    match crate::config::Config::set_reasoning_display(mode) {
        Ok(()) => app.push_display_message(DisplayMessage::system(format!(
            "Saved thinking display: {}. Applied to this session immediately.",
            mode.label()
        ))),
        Err(error) => app.push_display_message(DisplayMessage::error(format!(
            "Applied thinking display {} for this session, but failed to save it as the default: {}",
            mode.label(),
            error
        ))),
    }

    true
}

pub(in crate::alphacode_tui::tui::app) fn handle_config_command(
    app: &mut App,
    trimmed: &str,
) -> bool {
    if handle_alignment_command(app, trimmed) {
        return true;
    }

    if handle_reasoning_display_command(app, trimmed) {
        return true;
    }

    if handle_compact_notifications_command(app, trimmed) {
        return true;
    }

    if handle_show_alphagrep_output_command(app, trimmed) {
        return true;
    }

    if handle_tool_call_details_command(app, trimmed) {
        return true;
    }

    if handle_swarm_prompt_command(app, trimmed) {
        return true;
    }

    if handle_agents_command(app, trimmed) {
        return true;
    }

    if trimmed == "/compact mode" || trimmed == "/compact mode status" {
        let mode = app
            .registry
            .compaction()
            .try_read()
            .map(|manager| manager.mode())
            .unwrap_or_default();
        app.push_display_message(DisplayMessage::system(format!(
            "Compaction mode: {}\nAvailable: reactive, proactive, semantic\nUse /compact mode <mode> to change it for this session.",
            mode.as_str()
        )));
        return true;
    }

    if let Some(mode_str) = trimmed.strip_prefix("/compact mode ") {
        let mode_str = mode_str.trim();
        let Some(mode) = crate::config::CompactionMode::parse(mode_str) else {
            app.push_display_message(DisplayMessage::error(
                "Usage: /compact mode <reactive|proactive|semantic>".to_string(),
            ));
            return true;
        };

        match app.registry.compaction().try_write() {
            Ok(mut manager) => {
                manager.set_mode(mode.clone());
                let label = mode.as_str();
                app.push_display_message(DisplayMessage::system(format!(
                    "✓ Compaction mode → {}",
                    label
                )));
                app.set_status_notice(format!("Compaction: {}", label));
            }
            Err(_) => {
                app.push_display_message(DisplayMessage::error(
                    "Cannot access compaction manager (lock held)".to_string(),
                ));
            }
        }
        return true;
    }

    if trimmed == "/compact" {
        if !app.provider.supports_compaction() {
            app.push_display_message(DisplayMessage::system(
                "Manual compaction is not available for this provider.".to_string(),
            ));
            return true;
        }
        let compaction = app.registry.compaction();
        match compaction.try_write() {
            Ok(mut manager) => {
                let provider_messages = app.materialized_provider_messages();
                let stats = manager.stats_with(&provider_messages);
                let status_msg = format!(
                    "Context Status:\n\
                    • Messages: {} (active), {} (total history)\n\
                    • Token usage: ~{}k (estimate ~{}k) / {}k ({:.1}%)\n\
                    • Has summary: {}\n\
                    • Compacting: {}",
                    stats.active_messages,
                    stats.total_turns,
                    stats.effective_tokens / 1000,
                    stats.token_estimate / 1000,
                    manager.token_budget() / 1000,
                    stats.context_usage * 100.0,
                    if stats.has_summary { "yes" } else { "no" },
                    if stats.is_compacting {
                        "in progress..."
                    } else {
                        "no"
                    }
                );

                match manager.force_compact_with(&provider_messages, app.provider.clone()) {
                    Ok(()) => {
                        app.set_status_notice(App::format_compaction_progress_notice(
                            std::time::Duration::ZERO,
                        ));
                        app.push_display_message(DisplayMessage {
                            role: "system".to_string(),
                            content: format!(
                                "{}\n\n{}\n\
                                The summary will be applied automatically when ready.\n\
                                Use /help compact for details.",
                                status_msg,
                                App::format_compaction_started_message("manual")
                            ),
                            tool_calls: vec![],
                            duration_secs: None,
                            title: None,
                            tool_data: None,
                        });
                    }
                    Err(reason) => {
                        app.push_display_message(DisplayMessage {
                            role: "system".to_string(),
                            content: format!(
                                "{}\n\n⚠ Cannot compact: {}\n\
                                Try /fix for emergency recovery.",
                                status_msg, reason
                            ),
                            tool_calls: vec![],
                            duration_secs: None,
                            title: None,
                            tool_data: None,
                        });
                    }
                }
            }
            Err(_) => {
                app.push_display_message(DisplayMessage {
                    role: "system".to_string(),
                    content: "⚠ Cannot access compaction manager (lock held)".to_string(),
                    tool_calls: vec![],
                    duration_secs: None,
                    title: None,
                    tool_data: None,
                });
            }
        }
        return true;
    }

    if trimmed == "/fix" {
        app.run_fix_command();
        return true;
    }

    // /doctor — diagnostics: check configuration, providers, and health
    if trimmed == "/doctor" {
        handle_doctor_command(app);
        return true;
    }

    // /context is intentionally NOT handled here. `state_ui::handle_info_command`
    // owns the full session-context snapshot (prompt composition, compaction,
    // session state, todos, side panel, ...) and titles the card "Context". This
    // dispatch slot runs earlier in the chain, so a local handler here would
    // shadow it and replace the real report with a token counter.

    // /verify — verify the last change against tests/build
    if trimmed == "/verify" {
        handle_verify_command(app);
        return true;
    }

    // /init — initialize project configuration (ALPHACODE.md)
    if trimmed == "/init" {
        handle_init_command(app);
        return true;
    }

    if handle_usage_command(app, trimmed) {
        return true;
    }

    if trimmed == "/subscription" || trimmed == "/subscription status" {
        app.show_alphacode_subscription_status();
        return true;
    }

    if trimmed == "/config" {
        use crate::alphacode_tui::config::config;
        app.push_display_message(DisplayMessage {
            role: "system".to_string(),
            content: config().display_string(),
            tool_calls: vec![],
            duration_secs: None,
            title: None,
            tool_data: None,
        });
        return true;
    }

    if trimmed == "/config ui" || trimmed == "/config overlay" {
        app.open_config_overlay();
        return true;
    }

    if trimmed == "/config init" || trimmed == "/config create" {
        use crate::alphacode_tui::config::Config;
        match Config::create_default_config_file() {
            Ok(path) => {
                app.push_display_message(DisplayMessage {
                    role: "system".to_string(),
                    content: format!(
                        "Created default config file at:\n{}\n\nEdit this file to customize your keybindings and settings.",
                        path.display()
                    ),
                    tool_calls: vec![],
                    duration_secs: None,
                    title: None,
                    tool_data: None,
                });
            }
            Err(e) => {
                app.push_display_message(DisplayMessage {
                    role: "system".to_string(),
                    content: format!("Failed to create config file: {}", e),
                    tool_calls: vec![],
                    duration_secs: None,
                    title: None,
                    tool_data: None,
                });
            }
        }
        return true;
    }

    if trimmed == "/config edit" {
        use crate::alphacode_tui::config::Config;
        if let Some(path) = Config::path() {
            if !path.exists()
                && let Err(e) = Config::create_default_config_file()
            {
                app.push_display_message(DisplayMessage {
                    role: "system".to_string(),
                    content: format!("Failed to create config file: {}", e),
                    tool_calls: vec![],
                    duration_secs: None,
                    title: None,
                    tool_data: None,
                });
                return true;
            }

            let editor = std::env::var("EDITOR").unwrap_or_else(|_| "nano".to_string());
            app.push_display_message(DisplayMessage {
                role: "system".to_string(),
                content: format!(
                    "Opening config in editor...\n{} {}\n\n*Restart alphacode after editing for changes to take effect.*",
                    editor,
                    path.display()
                ),
                tool_calls: vec![],
                duration_secs: None,
                title: None,
                tool_data: None,
            });

            // $EDITOR may contain arguments (e.g. "zed --wait" or "code -w"), so
            // split on whitespace and use the first token as the binary, passing
            // the rest as leading args before the file path. Report spawn errors
            // instead of swallowing them so the user is not left confused.
            let mut parts = editor.split_whitespace();
            match parts.next() {
                Some(bin) => {
                    let extra: Vec<&str> = parts.collect();
                    if let Err(e) = std::process::Command::new(bin)
                        .args(&extra)
                        .arg(&path)
                        .spawn()
                    {
                        app.push_display_message(DisplayMessage::error(format!(
                            "Failed to launch editor '{}': {}",
                            editor, e
                        )));
                    }
                }
                None => {
                    app.push_display_message(DisplayMessage::error(
                        "$EDITOR is set to an empty value; cannot open config.".to_string(),
                    ));
                }
            }
        }
        return true;
    }

    if trimmed.starts_with("/config ") {
        app.push_display_message(DisplayMessage::error(
            "Usage: /config (show), /config ui (interactive settings), /config init (create), \
             /config edit (open in editor)"
                .to_string(),
        ));
        return true;
    }

    false
}
