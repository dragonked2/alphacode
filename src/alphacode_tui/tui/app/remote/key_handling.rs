use super::*;
use crate::alphacode_tui::tui::app as app_mod;
use crate::alphacode_tui::tui::app::PendingRemoteRewindNotice;

pub(in crate::alphacode_tui::tui::app) fn handle_remote_char_input(app: &mut App, c: char) {
    input::handle_text_input(app, &c.to_string());
}

pub(in crate::alphacode_tui::tui::app) async fn send_interleave_now(
    app: &mut App,
    content: String,
    images: Vec<(String, String)>,
    remote: &mut RemoteConnection,
) {
    if content.trim().is_empty() {
        return;
    }
    let msg_clone = content.clone();
    match remote.soft_interrupt(content, images, false).await {
        Err(e) => {
            app.push_display_message(DisplayMessage::error(format!(
                "Failed to send interleave: {}",
                e
            )));
        }
        Ok(request_id) => {
            app.track_pending_soft_interrupt(request_id, msg_clone);
            app.set_status_notice("⏭ Interleave sent");
        }
    }
}

pub(in crate::alphacode_tui::tui::app) async fn handle_remote_update_command(
    app: &mut App,
    remote: &mut RemoteConnection,
) -> Result<()> {
    reload_stale_remote_server_before_update(app, remote).await?;

    let session_id = app
        .remote_session_id
        .clone()
        .unwrap_or_else(|| crate::id::new_id("ses"));
    app.start_background_client_update(session_id);
    Ok(())
}

pub(in crate::alphacode_tui::tui::app) async fn reload_stale_remote_server_before_update(
    app: &mut App,
    remote: &mut RemoteConnection,
) -> Result<bool> {
    if app.remote_server_has_update != Some(true) {
        return Ok(false);
    }

    app.append_reload_message("Reloading stale server before checking for client updates...");
    remote.reload().await?;
    Ok(true)
}

async fn apply_remote_effort_direction(
    app: &mut App,
    remote: &mut RemoteConnection,
    direction: i8,
) -> Result<()> {
    // Use the best-known provider/model identity (server-reported when
    // available, header hints during the pre-History bootstrap window) so
    // effort cycling works immediately after spawn instead of claiming the
    // provider does not support it until the History payload settles.
    let (provider_name, provider_model) = app.remote_effort_identity();
    let efforts =
        app_mod::inferred_reasoning_efforts(provider_name.as_deref(), provider_model.as_deref());
    if efforts.is_empty() {
        app.set_status_notice("Reasoning effort not available for this provider");
        return Ok(());
    }
    let current = app.remote_reasoning_effort_hint();
    let current = current.as_deref();
    let Some(next_index) =
        crate::alphacode_provider_core::reasoning::next_effort_index(&efforts, current, direction)
    else {
        return Ok(());
    };
    let next_effort = efforts[next_index];
    if Some(next_effort) == current {
        let label = app_mod::effort_display_label(next_effort);
        app.set_status_notice(format!(
            "Effort: {} (already at {})",
            label,
            if direction > 0 { "max" } else { "min" }
        ));
    } else {
        let request_id = remote.set_reasoning_effort(next_effort).await?;
        app.note_remote_effort_request(request_id, next_effort.to_string());
        app.invalidate_model_picker_cache();
        app.set_status_notice(format!(
            "Effort: {} (awaiting confirmation)",
            app_mod::effort_display_label(next_effort)
        ));
    }
    Ok(())
}

fn remote_rewindable_messages(app: &App) -> Vec<&DisplayMessage> {
    app.display_messages()
        .iter()
        .filter(|message| matches!(message.role.as_str(), "user" | "assistant"))
        .collect()
}

fn show_remote_rewind_history(app: &mut App) {
    let rewindable = remote_rewindable_messages(app);
    if rewindable.is_empty() {
        app.push_display_message(DisplayMessage::system(
            "No messages in conversation.".to_string(),
        ));
        return;
    }

    let mut history = String::from("Conversation history:\n\n");
    for (i, msg) in rewindable.iter().enumerate() {
        let role_str = match msg.role.as_str() {
            "user" => "👤 User",
            "assistant" => "🤖 Assistant",
            _ => "💬 Message",
        };
        let preview = crate::util::truncate_str(&msg.content, 80);
        history.push_str(&format!("  {} {} - {}\n", i + 1, role_str, preview));
    }
    history.push_str("\nUse /rewind N to rewind to message N (removes all messages after).");
    history.push_str(" After rewinding, use /rewind undo to restore the removed messages.");
    app.push_display_message(DisplayMessage::system(history));
}

async fn handle_remote_rewind_command(
    app: &mut App,
    remote: &mut RemoteConnection,
    trimmed: &str,
) -> Result<bool> {
    if trimmed == "/rewind" {
        show_remote_rewind_history(app);
        return Ok(true);
    }

    if trimmed == "/rewind undo" {
        remote.rewind_undo().await?;
        app.pending_remote_rewind_notice = Some(PendingRemoteRewindNotice {
            undo: true,
            message_index: None,
            changed_messages: 0,
        });
        app.set_status_notice("Undoing rewind...");
        return Ok(true);
    }

    let Some(num_str) = trimmed.strip_prefix("/rewind ") else {
        return Ok(false);
    };

    let message_count = remote_rewindable_messages(app).len();
    if message_count == 0 {
        app.push_display_message(DisplayMessage::system(
            "No messages in conversation.".to_string(),
        ));
        return Ok(true);
    }

    match num_str.trim().parse::<usize>() {
        Ok(n) if n > 0 && n <= message_count => {
            remote.rewind(n).await?;
            app.pending_remote_rewind_notice = Some(PendingRemoteRewindNotice {
                undo: false,
                message_index: Some(n),
                changed_messages: message_count - n,
            });
            app.set_status_notice(format!("Rewinding to message {}...", n));
        }
        Ok(n) => {
            app.push_display_message(DisplayMessage::error(format!(
                "Invalid message number: {}. Valid range: 1-{}",
                n, message_count
            )));
        }
        Err(_) => {
            app.push_display_message(DisplayMessage::error(format!(
                "Usage: /rewind N where N is a message number (1-{})",
                message_count
            )));
        }
    }

    Ok(true)
}

impl App {
    pub(super) async fn handle_account_picker_command_remote(
        &mut self,
        remote: &mut RemoteConnection,
        command: crate::alphacode_tui::tui::account_picker::AccountPickerCommand,
    ) -> Result<()> {
        match command {
            crate::alphacode_tui::tui::account_picker::AccountPickerCommand::OpenAccountCenter {
                provider_filter,
            } => self.open_account_center(provider_filter.as_deref()),
            crate::alphacode_tui::tui::account_picker::AccountPickerCommand::OpenAddReplaceFlow {
                provider_filter,
            } => self.open_account_add_replace_flow(provider_filter.as_deref()),
            crate::alphacode_tui::tui::account_picker::AccountPickerCommand::SubmitInput(input) => {
                if super::super::commands_add::handle_add_command(self, input.trim()) {
                    return Ok(());
                }
                crate::alphacode_tui::tui::app::auth::handle_account_command_remote(self, &input, remote).await?;
            }
            crate::alphacode_tui::tui::account_picker::AccountPickerCommand::PromptValue {
                prompt,
                command_prefix,
                empty_value,
                status_notice,
            } => self.prompt_account_value(prompt, command_prefix, empty_value, status_notice),
            crate::alphacode_tui::tui::account_picker::AccountPickerCommand::PromptNew { provider } => {
                self.prompt_new_account_label(provider)
            }
            other => {
                if let Some(command) = crate::alphacode_tui::tui::app::auth::account_command_from_picker(&other) {
                    crate::alphacode_tui::tui::app::auth::execute_account_command_remote(self, command, remote)
                        .await?;
                }
            }
        }
        Ok(())
    }
}

pub(in crate::alphacode_tui::tui::app) async fn handle_remote_key(
    app: &mut App,
    code: KeyCode,
    modifiers: KeyModifiers,
    remote: &mut RemoteConnection,
) -> Result<()> {
    handle_remote_key_internal(app, code, modifiers, remote, None).await
}

pub(in crate::alphacode_tui::tui::app) async fn handle_remote_key_event(
    app: &mut App,
    event: KeyEvent,
    remote: &mut RemoteConnection,
) -> Result<()> {
    handle_remote_key_internal(
        app,
        event.code,
        event.modifiers,
        remote,
        input::text_input_for_key_event(&event),
    )
    .await
}

async fn handle_remote_key_internal(
    app: &mut App,
    code: KeyCode,
    modifiers: KeyModifiers,
    remote: &mut RemoteConnection,
    text_input: Option<String>,
) -> Result<()> {
    let mut code = code;
    let mut modifiers = modifiers;
    ctrl_bracket_fallback_to_esc(&mut code, &mut modifiers);

    // Alt+5 always resets the simulator before modal routing, including in the
    // remote/client mode used by self-dev sessions.
    if app.handle_onboarding_sim_reset_shortcut(code, modifiers) {
        return Ok(());
    }

    // The onboarding simulator owns all key handling while active (and Cmd+5
    // toggles it). Handle it first so no real onboarding action can leak through.
    if app.handle_onboarding_sim_key(code, modifiers) {
        return Ok(());
    }

    if app.handle_onboarding_continue_prompt_key(code) {
        return Ok(());
    }

    // The transcript find-in-page overlay claims every key while it is open,
    // so it is checked before the other modals: it is the most recently
    // opened surface and the user is typing into it.
    if app.transcript_search_is_open() {
        app.handle_transcript_search_key(code, modifiers);
        return Ok(());
    }

    if app.prompt_history_search.is_some() {
        app.handle_prompt_history_search_key(code, modifiers);
        return Ok(());
    }

    if app.changelog_scroll.is_some() {
        return app.handle_changelog_key(code);
    }

    if app.help_scroll.is_some() {
        return app.handle_help_key(code, modifiers);
    }

    if app.session_picker_overlay.is_some() {
        return app.handle_session_picker_key(code, modifiers);
    }

    if app.login_picker_overlay.is_some() {
        return app.handle_login_picker_key(code, modifiers);
    }

    if app.account_picker_overlay.is_some() {
        if let Some(command) = app.next_account_picker_action(code, modifiers)? {
            app.handle_account_picker_command_remote(remote, command)
                .await?;
        }
        return Ok(());
    }

    if let Some(ref picker) = app.inline_interactive_state
        && !picker.preview
    {
        return app.handle_inline_interactive_key(code, modifiers);
    }

    if app.handle_inline_interactive_preview_key(&code, modifiers)? {
        return Ok(());
    }

    // While the runtime model picker preview is visible, route its
    // favorite/default hotkeys (Ctrl+O set default, Ctrl+N toggle favorite) to
    // the focused picker handler before the remote global Ctrl-key handling
    // can claim them. This mirrors the local path in `input.rs`
    // `handle_key_core`.
    if app.model_picker_preview_hotkey(code, modifiers)? {
        return Ok(());
    }

    // Match local focus ownership: an existing modal claims its keys before
    // F1 can open help. Otherwise help can cover a search while keystrokes
    // still go to the search hidden beneath it.
    if code == KeyCode::F(1) && modifiers.is_empty() {
        app.open_help();
        return Ok(());
    }

    // Match the local composer path: expanding a toast must not consume
    // Enter, and it remains available while the user has a remote draft.
    if code == KeyCode::Char('e')
        && modifiers == KeyModifiers::ALT
        && crate::alphacode_tui::tui::ui_error_toast::toggle_latest_expand().is_some()
    {
        return Ok(());
    }

    // Inline hotkey feedback: when a known-but-rarely-used chord is pressed,
    // show "you just pressed X → does Y". Placed after the overlay handlers so
    // overlay-local keys stay silent. Unknown chords are reported at the
    // fall-through points below.
    app.observe_known_hotkey(code, modifiers, true);

    if input::handle_visible_copy_shortcut(app, code, modifiers) {
        return Ok(());
    }

    if input::is_clipboard_paste_shortcut(code, modifiers) {
        input::paste_from_clipboard_shortcut(app, modifiers);
        return Ok(());
    }

    if input::is_next_prompt_new_session_hotkey(code, modifiers) {
        app.toggle_next_prompt_new_session_routing();
        return Ok(());
    }

    if app.dictation_key_matches(code, modifiers) {
        app.handle_dictation_trigger();
        return Ok(());
    }

    if app.new_terminal_key_matches(code, modifiers) {
        app.handle_new_terminal_hotkey();
        return Ok(());
    }

    // Accept an armed post-error fallback offer: stage the route switch and
    // resend so the remote dispatcher applies it (SetRoute + payload resend).
    // Checked before the merge offer to match the local key-handling order
    // (both share the same accept key).
    if app.pending_fallback_offer.is_some()
        && !app.is_processing
        && app.fallback_switch_key_matches(code, modifiers)
    {
        app.apply_pending_fallback_offer();
        return Ok(());
    }

    // Accept an armed "merge the diverged update" offer (self-dev/remote
    // sessions surface the same update card as local ones).
    if app.merge_offer_key_matches(code, modifiers) {
        app.accept_update_merge_offer();
        return Ok(());
    }

    if app.open_resume_key_matches(code, modifiers) {
        app.open_session_picker();
        return Ok(());
    }

    if handle_workspace_navigation_key(app, code, modifiers, remote).await? {
        return Ok(());
    }

    if app.toggle_keys.side_panel.matches(code, modifiers) {
        app.toggle_side_panel();
        return Ok(());
    }

    // Swarm views: Alt+N cycles chat → inline controls → full live page → chat.
    // Selection/open/prompt controls stay available in both active views, while
    // plain typing continues to flow to the chat input.
    if app.toggle_keys.swarm_panel_focus.matches(code, modifiers) {
        match app.cycle_swarm_panel_view() {
            app_mod::tui_state::SwarmPanelView::Chat => {
                app.set_status_notice("Swarm view closed");
            }
            app_mod::tui_state::SwarmPanelView::Controls => {
                app.set_status_notice(crate::alphacode_tui::tui::keybind::swarm_view_hint(
                    "full page",
                ));
            }
            app_mod::tui_state::SwarmPanelView::FullPage => {
                app.set_status_notice(crate::alphacode_tui::tui::keybind::swarm_page_hint());
            }
        }
        return Ok(());
    }
    {
        use crate::alphacode_tui::tui::TuiState as _;
        if app.swarm_panel_focused() && app.handle_swarm_panel_key(code, modifiers) {
            return Ok(());
        }
    }
    let macos_option_shortcut =
        crate::alphacode_tui::tui::keybind::shortcut_char_for_macos_option_key(code, modifiers);
    if app.toggle_keys.diagram_pane.matches(code, modifiers) {
        app.toggle_diagram_pane_position();
        return Ok(());
    }
    if let Some(direction) = app.model_switch_keys.direction_for(code, modifiers) {
        app.record_keybinding_fast(
            crate::alphacode_tui::tui::app::shortcut_hints::LearnableAction::ModelSwitch,
        );
        remote.cycle_model(direction).await?;
        return Ok(());
    }
    if let Some(direction) = app.effort_switch_keys.direction_for(code, modifiers) {
        app.record_keybinding_fast(
            crate::alphacode_tui::tui::app::shortcut_hints::LearnableAction::EffortCycle,
        );
        apply_remote_effort_direction(app, remote, direction).await?;
        return Ok(());
    }
    if cfg!(target_os = "macos")
        && !matches!(app.status, ProcessingStatus::RunningTool(_))
        && let Some(direction) = app
            .effort_switch_keys
            .macos_option_arrow_escape_direction_for(code, modifiers)
    {
        apply_remote_effort_direction(app, remote, direction).await?;
        return Ok(());
    }
    if app.toggle_keys.typing_scroll_lock.matches(code, modifiers) {
        app.toggle_typing_scroll_lock();
        return Ok(());
    }
    if app.toggle_keys.todo_card.matches(code, modifiers) {
        crate::alphacode_tui::tui::info_widget::session_todos(None);
        return Ok(());
    }
    if app.centered_toggle_keys.matches(code, modifiers) {
        app.record_keybinding_fast(
            crate::alphacode_tui::tui::app::shortcut_hints::LearnableAction::Alignment,
        );
        app.toggle_centered_mode();
        return Ok(());
    }
    app.normalize_diagram_state();
    let diagram_available = app.diagram_available();
    if app.handle_diagram_focus_key(code, modifiers, diagram_available) {
        return Ok(());
    }
    if app.handle_diff_pane_focus_key(code, modifiers) {
        return Ok(());
    }

    if input::handle_input_selection_key(app, code, modifiers) {
        return Ok(());
    }
    if modifiers == KeyModifiers::CONTROL && code == KeyCode::Char('c') && app.has_input_selection()
    {
        app.copy_input_selection_to_clipboard();
        return Ok(());
    }

    if modifiers.contains(KeyModifiers::ALT) || macos_option_shortcut.is_some() {
        let alt_code = macos_option_shortcut.map(KeyCode::Char).unwrap_or(code);
        match alt_code {
            KeyCode::Char('b') => {
                if matches!(app.status, ProcessingStatus::RunningTool(_)) {
                    remote.background_tool().await?;
                    app.set_status_notice("Moving tool to background...");
                    return Ok(());
                }
                app.cursor_pos = app.find_word_boundary_back();
                return Ok(());
            }
            // Alt/Option+Left/Right move by word, matching Alt+B / Alt+F.
            KeyCode::Left => {
                app.cursor_pos = app.find_word_boundary_back();
                return Ok(());
            }
            KeyCode::Char('f') | KeyCode::Right => {
                app.cursor_pos = app.find_word_boundary_forward();
                return Ok(());
            }
            KeyCode::Char('d') => {
                let end = app.find_word_boundary_forward();
                if app.cursor_pos < end {
                    app.remember_input_undo_state();
                }
                app.replace_input_range(app.cursor_pos..end, "");
                return Ok(());
            }
            KeyCode::Backspace | KeyCode::Delete | KeyCode::Char('\u{7f}') => {
                input::delete_input_word_back(app);
                return Ok(());
            }
            KeyCode::Char('v') => {
                app.paste_from_clipboard();
                return Ok(());
            }
            _ => {}
        }
    }

    if modifiers.contains(KeyModifiers::SUPER) {
        match code {
            KeyCode::Backspace | KeyCode::Delete | KeyCode::Char('\u{7f}') => {
                input::delete_input_word_back(app);
                return Ok(());
            }
            KeyCode::Left | KeyCode::Home | KeyCode::Char('a') => {
                app.cursor_pos = 0;
                return Ok(());
            }
            KeyCode::Right | KeyCode::End | KeyCode::Char('e') => {
                app.cursor_pos = app.input.len();
                return Ok(());
            }
            KeyCode::Char('z') => {
                app.undo_input_change();
                return Ok(());
            }
            KeyCode::Char('x') => {
                if app.has_input_selection() {
                    app.cut_input_selection_to_clipboard();
                } else {
                    input::cut_input_line_to_clipboard(app);
                }
                return Ok(());
            }
            KeyCode::Char('v') => {
                app.paste_from_clipboard();
                return Ok(());
            }
            _ => {}
        }
    }

    if app.handle_command_suggestion_key(code, modifiers) {
        return Ok(());
    }

    if let Some(amount) = app.scroll_keys.scroll_amount(code, modifiers) {
        if amount < 0 {
            app.scroll_up((-amount) as usize);
        } else {
            app.scroll_down(amount as usize);
        }
        return Ok(());
    }

    if let Some(dir) = app.scroll_keys.prompt_jump(code, modifiers) {
        if dir < 0 {
            app.scroll_to_prev_prompt();
        } else {
            app.scroll_to_next_prompt();
        }
        return Ok(());
    }

    if let Some(ratio) = App::ctrl_side_panel_ratio_preset(&code, modifiers) {
        app.set_side_panel_ratio_preset(ratio);
        return Ok(());
    }

    if let Some(rank) = App::ctrl_prompt_rank(&code, modifiers) {
        app.scroll_to_recent_prompt_rank(rank);
        return Ok(());
    }

    if app.centered_toggle_keys.matches(code, modifiers) {
        app.record_keybinding_fast(
            crate::alphacode_tui::tui::app::shortcut_hints::LearnableAction::Alignment,
        );
        app.toggle_centered_mode();
        return Ok(());
    }

    if app.scroll_keys.is_bookmark(code, modifiers) {
        app.toggle_scroll_bookmark();
        return Ok(());
    }

    if code == KeyCode::BackTab {
        app.cycle_model_favorite_hotkey();
        return Ok(());
    }

    if app.toggle_keys.diff_mode_cycle.matches(code, modifiers) {
        app.diff_mode = app.diff_mode.cycle();
        if !app.diff_pane_visible() {
            app.diff_pane_focus = false;
        }
        let status = format!("Diffs: {}", app.diff_mode.label());
        app.set_status_notice(&status);
        return Ok(());
    }

    if input::handle_workspace_widget_shortcut(app, code, modifiers) {
        return Ok(());
    }

    if modifiers == KeyModifiers::CONTROL && code == KeyCode::Down {
        input::handle_prompt_history_navigation(app, code, modifiers);
        return Ok(());
    }

    if modifiers.contains(KeyModifiers::CONTROL) {
        if app.handle_diagram_ctrl_key(code, diagram_available) {
            return Ok(());
        }
        match code {
            KeyCode::Char('b') => {
                if matches!(app.status, ProcessingStatus::RunningTool(_)) {
                    remote.background_tool().await?;
                    app.set_status_notice("Moving tool to background...");
                    return Ok(());
                }
                if app.cursor_pos > 0 {
                    app.cursor_pos = app.find_word_boundary_back();
                }
                return Ok(());
            }
            KeyCode::Char('c') | KeyCode::Char('d') => {
                if app.is_processing {
                    remote.cancel_with_reason("keyboard_ctrl_c_or_d").await?;
                    app.set_status_notice("Interrupting...");
                } else {
                    app.handle_quit_request();
                }
                return Ok(());
            }
            KeyCode::Char('r') => {
                app.open_prompt_history_search();
                return Ok(());
            }
            KeyCode::Char('l') => {
                // Terminal-style view clear (context kept); the diagram/diff
                // focus handler above wins while a side pane is available.
                app.clear_view_keep_context();
                return Ok(());
            }
            KeyCode::Char('u') => {
                input::delete_input_to_start(app);
                return Ok(());
            }
            KeyCode::Char('k') => {
                input::delete_input_to_end(app);
                return Ok(());
            }
            KeyCode::Char('z') => {
                app.undo_input_change();
                return Ok(());
            }
            KeyCode::Char('x') => {
                if app.has_input_selection() {
                    app.cut_input_selection_to_clipboard();
                } else {
                    input::cut_input_line_to_clipboard(app);
                }
                return Ok(());
            }
            KeyCode::Char('a') => {
                app.cursor_pos = 0;
                return Ok(());
            }
            KeyCode::Char('e') => {
                app.cursor_pos = app.input.len();
                return Ok(());
            }
            KeyCode::Char('f') => {
                // Ctrl+F opens find-in-page over the transcript. Word-forward
                // stays available on Alt+F and Ctrl+Right.
                app.open_transcript_search();
                return Ok(());
            }
            KeyCode::Left => {
                if app.cursor_pos > 0 {
                    app.cursor_pos = app.find_word_boundary_back();
                }
                return Ok(());
            }
            KeyCode::Right => {
                if app.cursor_pos < app.input.len() {
                    app.cursor_pos = app.find_word_boundary_forward();
                }
                return Ok(());
            }
            KeyCode::Char('w') | KeyCode::Char('\u{8}') | KeyCode::Backspace => {
                input::delete_input_word_back(app);
                return Ok(());
            }
            KeyCode::Char('s') => {
                app.toggle_input_stash();
                return Ok(());
            }
            KeyCode::Char('p') => {
                if app.auto_poke_incomplete_todos {
                    let cleared = app_mod::commands::disable_auto_poke(app);
                    app.set_status_notice("Poke: OFF");
                    app.push_display_message(DisplayMessage::system(
                        app_mod::commands::poke_disabled_message(cleared),
                    ));
                } else {
                    match app_mod::commands::activate_auto_poke(app) {
                        app_mod::commands::PokeActivation::EnabledNoIncomplete => {
                            app.push_display_message(DisplayMessage::system(
                                app_mod::commands::poke_enabled_without_incomplete_message(),
                            ));
                        }
                        app_mod::commands::PokeActivation::Queued => {
                            app.push_display_message(DisplayMessage::system(
                                app_mod::commands::poke_queued_display_message(),
                            ));
                        }
                        app_mod::commands::PokeActivation::SendNow {
                            incomplete_count,
                            poke_msg,
                        } => {
                            app.push_display_message(DisplayMessage::system(
                                app_mod::commands::poke_triggered_display_message(incomplete_count),
                            ));

                            let _ = begin_remote_send(
                                app,
                                remote,
                                poke_msg,
                                vec![],
                                true,
                                None,
                                true,
                                0,
                            )
                            .await;
                            app.visible_turn_started = Some(Instant::now());
                        }
                    }
                }
                return Ok(());
            }
            KeyCode::Char('v') => {
                app.paste_from_clipboard();
                return Ok(());
            }
            KeyCode::Tab | KeyCode::Char('t') => {
                // Queue mode was removed: mid-turn prompts now always interleave.
                return Ok(());
            }
            KeyCode::Up => {
                let had_pending = app.retrieve_pending_message_for_edit();
                if had_pending {
                    let _ = remote.cancel_soft_interrupts().await;
                } else {
                    input::handle_prompt_history_navigation(app, code, modifiers);
                }
                return Ok(());
            }
            KeyCode::Down => {
                input::handle_prompt_history_navigation(app, code, modifiers);
                return Ok(());
            }
            _ => {}
        }
    }

    if code == KeyCode::Enter
        && modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER)
    {
        if app.activate_picker_from_preview() {
            return Ok(());
        }

        if !app.input.is_empty() {
            let prepared = input::take_prepared_input(app);

            let trimmed = prepared.raw_input.trim_start();
            if trimmed.starts_with('/')
                && !crate::alphacode_tui::tui::composer_token::is_typing_path(trimmed)
            {
                submit_remote_slash_input(app, remote, prepared).await?;
                return Ok(());
            }
            if input::extract_input_shell_command(&prepared.expanded).is_some() {
                submit_prepared_remote_input(app, remote, prepared).await?;
                return Ok(());
            }
            let routes_to_new_session = app.route_next_prompt_to_new_session
                && !trimmed.starts_with('/')
                && input::extract_input_shell_command(trimmed).is_none();
            if routes_to_new_session {
                route_prepared_input_to_new_remote_session(app, remote, prepared).await?;
                return Ok(());
            }

            match app.send_action(true) {
                SendAction::Submit => submit_prepared_remote_input(app, remote, prepared).await?,
                SendAction::Interleave => {
                    app.send_interleave_now(prepared.expanded, prepared.images, remote)
                        .await;
                }
            }
        }
        return Ok(());
    }

    if crate::alphacode_tui::tui::app::input::newline::enter_inserts_newline(app, code, modifiers) {
        return Ok(());
    }

    if input::handle_multiline_input_navigation(app, code, modifiers)
        || input::handle_prompt_history_navigation(app, code, modifiers)
    {
        return Ok(());
    }

    if let Some(text) = text_input.or_else(|| input::text_input_for_key(code, modifiers)) {
        input::handle_text_input(app, &text);
        return Ok(());
    }

    // Never fall through and insert literal text for unhandled Ctrl+key chords. This stays after
    // text_input so Ctrl+Alt/AltGr symbols delivered as final printable text still work.
    if modifiers.contains(KeyModifiers::CONTROL) {
        app.note_unrecognized_hotkey(code, modifiers, true);
        return Ok(());
    }

    if app
        .inline_interactive_state
        .as_ref()
        .map(|p| p.preview)
        .unwrap_or(false)
    {
        match code {
            KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown => {
                return app.handle_inline_interactive_key(code, modifiers);
            }
            _ => {}
        }
    }

    // A modified chord (or function key) that reached this point is not bound
    // to anything; tell the user instead of silently swallowing it.
    app.note_unrecognized_hotkey(code, modifiers, true);

    match code {
        KeyCode::Char(c) => {
            handle_remote_char_input(app, c);
        }
        KeyCode::Backspace
        | KeyCode::Delete
        | KeyCode::Left
        | KeyCode::Right
        | KeyCode::Home
        | KeyCode::End => {
            input::handle_basic_key(app, code);
        }
        KeyCode::Tab => {
            app.autocomplete();
        }
        KeyCode::Enter => {
            if input::consume_paste_trailing_enter() {
                app.set_status_notice("Paste protected · press Enter again to send");
                return Ok(());
            }
            if app.activate_picker_from_preview() {
                return Ok(());
            }
            if !app.input.is_empty() {
                let prepared = input::take_prepared_input(app);
                let trimmed = prepared.expanded.trim();
                if runtime_commands::handle(app, remote, trimmed).await? {
                    return Ok(());
                }

                if feature_commands::handle(app, remote, trimmed).await? {
                    return Ok(());
                }

                if session_commands::handle(app, remote, trimmed).await? {
                    return Ok(());
                }

                if workflow_commands::handle(app, remote, trimmed).await? {
                    return Ok(());
                }

                if trimmed.starts_with('/')
                    && !crate::alphacode_tui::tui::composer_token::is_typing_path(trimmed)
                {
                    submit_remote_slash_input(app, remote, prepared).await?;
                    return Ok(());
                }

                let routes_to_new_session = app.route_next_prompt_to_new_session
                    && !trimmed.starts_with('/')
                    && input::extract_input_shell_command(trimmed).is_none();
                if routes_to_new_session {
                    route_prepared_input_to_new_remote_session(app, remote, prepared).await?;
                    return Ok(());
                }

                match app.send_action(false) {
                    SendAction::Submit => {
                        submit_prepared_remote_input(app, remote, prepared).await?
                    }
                    SendAction::Interleave => {
                        app.send_interleave_now(prepared.expanded, prepared.images, remote)
                            .await;
                    }
                }
            }
        }
        KeyCode::Up | KeyCode::PageUp => {
            let inc = if code == KeyCode::PageUp { 10 } else { 1 };
            app.scroll_up(inc);
        }
        KeyCode::Down | KeyCode::PageDown => {
            let dec = if code == KeyCode::PageDown { 10 } else { 1 };
            app.scroll_down(dec);
        }
        KeyCode::Esc => {
            // Match the local escape stack: dismiss one transient toast
            // first, then close inline UI, and only then clear/interrupt the
            // composer. Otherwise remote sessions either leave an error toast
            // stuck on screen or discard a draft that local mode preserves.
            if crate::alphacode_tui::tui::ui_error_toast::dismiss_latest() {
                // The newest toast consumed this Escape key.
            } else if app
                .inline_interactive_state
                .as_ref()
                .map(|p| p.preview)
                .unwrap_or(false)
            {
                // Close only this layer; a second Esc reaches the clear-draft
                // branch below. Clearing here too would eat the draft in the
                // same keypress (matches the local fix in app/input.rs).
                app.inline_interactive_state = None;
                app.inline_view_state = None;
            } else if app.inline_view_state.is_some() {
                app.inline_view_state = None;
            } else if app.is_processing {
                let disabled_auto_poke = app.auto_poke_incomplete_todos
                    || app
                        .queued_messages
                        .iter()
                        .any(|message| app_mod::commands::is_poke_message(message));
                remote.cancel_with_reason("keyboard_escape").await?;
                if disabled_auto_poke {
                    app_mod::commands::disable_auto_poke(app);
                    app.set_status_notice("Interrupting... Auto-poke OFF");
                } else {
                    app.set_status_notice("Interrupting...");
                }
            } else {
                app.follow_chat_bottom();
                input::clear_input_for_escape(app);
            }
        }
        _ => {}
    }

    Ok(())
}

#[path = "key_handling/runtime_commands.rs"]
mod runtime_commands;

#[path = "key_handling/feature_commands.rs"]
mod feature_commands;

#[path = "key_handling/session_commands.rs"]
mod session_commands;

#[path = "key_handling/workflow_commands.rs"]
mod workflow_commands;
