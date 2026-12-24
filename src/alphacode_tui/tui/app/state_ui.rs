use super::state_ui_storage::infer_spawned_session_startup_hints;
use super::*;
use crate::alphacode_tui::tui::ui::tools_ui;
use crate::alphacode_tui::tui::{TuiState, backend};

impl App {
    pub(super) fn append_live_inline_images(
        &mut self,
        images: Vec<crate::session::RenderedImage>,
    ) -> bool {
        if images.is_empty() {
            return false;
        }
        self.remote_side_pane_images.extend(images);
        self.invalidate_side_pane_images_signature();
        self.update_pinned_images_auto_hide();
        true
    }

    fn recompute_display_message_stats(&mut self) {
        self.display_user_message_count = self
            .display_messages
            .iter()
            .filter(|message| message.effective_role() == "user")
            .count();
        self.display_edit_tool_message_count = self
            .display_messages
            .iter()
            .filter(|message| Self::display_message_is_edit_tool(message))
            .count();
    }

    /// Whether a single display message counts as an edit-tool message for the
    /// incrementally-maintained `display_edit_tool_message_count`.
    fn display_message_is_edit_tool(message: &DisplayMessage) -> bool {
        message
            .tool_data
            .as_ref()
            .map(|tool| tools_ui::is_edit_tool_name(&tool.name))
            .unwrap_or(false)
    }

    /// Fold a single message into the cached display-message counters with the
    /// given sign (+1 when added, -1 when removed). This keeps the counters
    /// O(1) per mutation instead of rescanning the whole transcript via
    /// `recompute_display_message_stats`, which made appending M messages one at
    /// a time cumulatively O(M^2).
    pub(super) fn adjust_display_message_stats(&mut self, message: &DisplayMessage, added: bool) {
        let delta: isize = if added { 1 } else { -1 };
        if message.effective_role() == "user" {
            self.display_user_message_count =
                (self.display_user_message_count as isize + delta).max(0) as usize;
        }
        if Self::display_message_is_edit_tool(message) {
            self.display_edit_tool_message_count =
                (self.display_edit_tool_message_count as isize + delta).max(0) as usize;
        }
    }

    pub(super) fn active_client_session_id(&self) -> Option<&str> {
        if self.is_remote {
            self.remote_session_id.as_deref()
        } else {
            Some(self.session.id.as_str())
        }
    }

    pub(super) fn note_client_focus(&mut self, force: bool) {
        let Some(session_id) = self.active_client_session_id() else {
            return;
        };
        let session_id = session_id.to_string();

        if !force
            && self.last_client_focus_session_id.as_deref() == Some(session_id.as_str())
            && self
                .last_client_focus_recorded_at
                .is_some_and(|last| last.elapsed() < Self::CLIENT_FOCUS_RECORD_DEBOUNCE)
        {
            return;
        }

        if crate::dictation::remember_last_focused_session(&session_id).is_ok() {
            self.last_client_focus_recorded_at = Some(Instant::now());
            self.last_client_focus_session_id = Some(session_id);
        }
    }

    pub(super) fn note_client_interaction(&mut self) {
        // Every key/mouse/paste event routes through here, which makes this the
        // one place that reliably knows the user is actively driving the UI.
        self.last_user_interaction = Some(std::time::Instant::now());
        // A terminal only delivers key/mouse/paste events to the focused window,
        // so receiving one is proof this window is focused *right now*. Adopt that
        // focus state directly instead of relying solely on FocusGained reports:
        // some compositors/multiplexers (Wayland tiling WMs, tmux, certain SSH
        // setups) can drop a FocusGained after a FocusLost, leaving the window
        // wrongly stuck as "unfocused idle". In that state the run loop throttles
        // repaints to ~1 Hz, so scrolling updates state but the screen only
        // repaints about once a second -- the intermittent "can't scroll" bug.
        if !self.client_focused {
            self.set_client_focused(true);
        }
        if !crate::perf::tui_policy().enable_focus_change {
            self.note_client_focus(false);
        }
    }

    /// Whether the client terminal currently has focus. Used to pause decorative
    /// animations and periodic idle redraws for backgrounded windows/tabs.
    pub(crate) fn client_focused(&self) -> bool {
        self.client_focused
    }

    /// Record a terminal focus-state change (from crossterm FocusGained/FocusLost).
    /// Returns true when a redraw is warranted (focus regained, so we repaint at
    /// full fidelity immediately).
    pub(super) fn set_client_focused(&mut self, focused: bool) -> bool {
        if self.client_focused == focused {
            return false;
        }
        self.client_focused = focused;
        if focused {
            // Repaint immediately so a newly-focused window is not stuck on the
            // last paused frame, and resume animation timing from "now".
            self.request_full_redraw();
            self.note_client_focus(true);
            true
        } else {
            false
        }
    }

    /// Whether a redraw is worth performing while the terminal is unfocused.
    ///
    /// In a tiling WM an unfocused window can still be visible, so sessions with
    /// live output (streaming/processing, scroll/scroll-copy animations, an active
    /// notification, a rate-limit countdown, or a transient remote startup phase)
    /// keep painting. A purely idle unfocused session skips redraws triggered by
    /// shared-server bus chatter from other sessions; it repaints fully on refocus.
    ///
    /// Reuses `periodic_redraw_required`, which already enumerates the live-activity
    /// conditions, minus the purely decorative idle donut (gated off when unfocused).
    pub(crate) fn unfocused_redraw_warranted(&self) -> bool {
        crate::alphacode_tui::tui::periodic_redraw_required(self)
    }

    pub fn display_messages(&self) -> &[DisplayMessage] {
        &self.display_messages
    }

    pub(super) fn bump_display_messages_version(&mut self) {
        self.recompute_display_message_stats();
        self.bump_display_messages_version_no_stats();
    }

    /// Drop the cached inline-image signature so the next prepared frame
    /// recomputes it. Needed when the image set changes without a
    /// display-messages mutation (e.g. a live SidePaneImages event).
    pub(super) fn invalidate_side_pane_images_signature(&mut self) {
        self.side_pane_images_signature_cache.set(None);
    }

    /// Bump the display-messages version without rescanning the transcript to
    /// recompute counters. Callers that have already maintained the cached
    /// counters incrementally (e.g. a single append) use this to stay O(1).
    pub(super) fn bump_display_messages_version_no_stats(&mut self) {
        self.display_messages_version = self.display_messages_version.wrapping_add(1);
        self.bump_context_revision();
        self.refresh_split_view_if_needed();
    }

    pub(super) fn bump_context_revision(&mut self) {
        self.context_revision = self.context_revision.wrapping_add(1);
    }

    /// Toggle scroll bookmark: stash current position and jump to bottom,
    /// or restore stashed position if already at bottom.
    pub(super) fn toggle_scroll_bookmark(&mut self) {
        if let Some(saved) = self.scroll_bookmark.take() {
            // We have a bookmark - teleport back to it
            self.scroll_offset = saved;
            self.auto_scroll_paused = saved > 0;
            self.set_status_notice("📌 Returned to bookmark");
        } else if self.auto_scroll_paused && self.scroll_offset > 0 {
            // We're scrolled up - save position and jump to bottom
            self.scroll_bookmark = Some(self.scroll_offset);
            self.follow_chat_bottom();
            self.set_status_notice("📌 Bookmark set - press again to return");
        }
        // If already at bottom with no bookmark, do nothing
    }

    pub(super) fn follow_chat_bottom_for_typing(&mut self) {
        if !self.typing_scroll_lock {
            self.follow_chat_bottom();
        }
    }

    pub(super) fn set_side_panel_snapshot(
        &mut self,
        snapshot: crate::side_panel::SidePanelSnapshot,
    ) {
        self.refresh_split_view_if_needed();
        let focus_split = self.split_view_enabled
            && self.side_panel.focused_page_id.as_deref()
                == Some(super::split_view::SPLIT_VIEW_PAGE_ID);
        let focus_observe = self.observe_mode_enabled
            && self.side_panel.focused_page_id.as_deref() == Some(super::observe::OBSERVE_PAGE_ID);
        let snapshot = if self.split_view_enabled {
            self.decorate_side_panel_with_split_view(snapshot, focus_split)
        } else {
            snapshot
        };
        let focus_todos = self.todos_view_enabled
            && self.side_panel.focused_page_id.as_deref()
                == Some(super::todos_view::TODOS_VIEW_PAGE_ID);
        let snapshot = if self.todos_view_enabled {
            self.decorate_side_panel_with_todos_view(snapshot, focus_todos)
        } else {
            snapshot
        };
        let mut snapshot = if self.observe_mode_enabled {
            self.decorate_side_panel_with_observe(snapshot, focus_observe)
        } else {
            snapshot
        };
        if self.side_panel_user_hidden && snapshot.focused_page_id.is_some() {
            snapshot.focused_page_id = None;
        }
        self.apply_side_panel_snapshot(snapshot);
    }

    pub(super) fn apply_side_panel_snapshot(
        &mut self,
        snapshot: crate::side_panel::SidePanelSnapshot,
    ) {
        let focused_before = self.side_panel.focused_page_id.clone();
        let focused_after = snapshot.focused_page_id.clone();
        let focused_changed = focused_before != focused_after;
        let focused_title_after = snapshot.focused_page().map(|page| page.title.clone());
        if let Some(focused_after) = focused_after.as_deref() {
            if focused_after != super::observe::OBSERVE_PAGE_ID {
                self.last_side_panel_focus_id = Some(focused_after.to_string());
            }
        } else if snapshot.pages.is_empty() {
            self.last_side_panel_focus_id = None;
        }
        self.last_side_panel_refresh = None;
        self.side_panel = snapshot;
        self.note_runtime_memory_event("side_panel_updated", "side_panel_snapshot_applied");
        if focused_changed {
            self.diff_pane_scroll = 0;
            self.diff_pane_scroll_x = 0;
            self.side_panel_image_zoom_percent = 100;
            self.diff_pane_auto_scroll = true;
        }
        if focused_changed {
            match (focused_after.as_deref(), focused_title_after.as_deref()) {
                (Some(super::split_view::SPLIT_VIEW_PAGE_ID), _) => {
                    self.set_status_notice("Split view")
                }
                (Some(super::todos_view::TODOS_VIEW_PAGE_ID), _) => self.set_status_notice("Todos"),
                (Some(super::observe::OBSERVE_PAGE_ID), _) => self.set_status_notice("Observe"),
                (Some("goals"), _) => self.set_status_notice("Goals"),
                (Some(id), Some(title)) if id.starts_with("goal.") => self.set_status_notice(title),
                _ => {}
            }
        }
        self.sync_diagram_fit_context();
        self.prewarm_focused_side_panel();
    }

    pub(super) fn refresh_side_panel_linked_content_if_due(&mut self) -> bool {
        let refresh_interval = crate::perf::tui_policy().linked_side_panel_refresh_interval;

        let should_refresh = self
            .side_panel
            .focused_page()
            .map(|page| page.source == crate::side_panel::SidePanelPageSource::LinkedFile)
            .unwrap_or(false);

        if !should_refresh {
            self.last_side_panel_refresh = None;
            return false;
        }

        let now = Instant::now();
        if self
            .last_side_panel_refresh
            .is_some_and(|last| now.duration_since(last) < refresh_interval)
        {
            return false;
        }

        self.last_side_panel_refresh = Some(now);
        let mut snapshot = self.side_panel.clone();
        let session_id = self.active_client_session_id().map(str::to_string);
        std::thread::spawn(move || {
            if crate::side_panel::refresh_linked_page_content(&mut snapshot, None)
                && let Some(session_id) = session_id
            {
                crate::bus::Bus::global().publish(crate::bus::BusEvent::SidePanelUpdated(
                    crate::bus::SidePanelUpdated {
                        session_id,
                        snapshot,
                    },
                ));
            }
        });

        false
    }

    pub(super) fn toggle_typing_scroll_lock(&mut self) {
        self.typing_scroll_lock = !self.typing_scroll_lock;
        let status = if self.typing_scroll_lock {
            "Typing scroll lock: ON - typing stays at current chat position"
        } else {
            "Typing scroll lock: OFF - typing follows chat bottom"
        };
        self.set_status_notice(status);
    }

    pub(super) fn toggle_centered_mode(&mut self) {
        self.centered = !self.centered;
        let mode = if self.centered {
            "Centered"
        } else {
            "Left-aligned"
        };
        self.set_status_notice(format!("Layout: {}", mode));
        self.prewarm_focused_side_panel();
    }

    pub fn set_centered(&mut self, centered: bool) {
        self.centered = centered;
        self.prewarm_focused_side_panel();
    }

    #[cfg(test)]
    pub(crate) fn set_remote_server_identity_for_tests(
        &mut self,
        name: Option<&str>,
        icon: Option<&str>,
        version: Option<&str>,
        session_id: Option<&str>,
    ) {
        self.is_remote = true;
        self.remote_server_short_name = name.map(str::to_string);
        self.remote_server_icon = icon.map(str::to_string);
        self.remote_server_version = version.map(str::to_string);
        self.remote_session_id = session_id.map(str::to_string);
    }

    /// Set the displayed remote connection type (e.g. "https/sse") for header
    /// tests. `None` clears it (unknown connection).
    #[cfg(test)]
    pub(crate) fn set_connection_type_for_tests(&mut self, connection_type: Option<&str>) {
        self.connection_type = connection_type.map(str::to_string);
    }

    fn prewarm_focused_side_panel(&self) {
        let Ok((terminal_width, terminal_height)) = crossterm::terminal::size() else {
            return;
        };
        let has_protocol = crate::alphacode_tui::tui::mermaid::protocol_type().is_some();
        let _ = crate::alphacode_tui::tui::prewarm_focused_side_panel(
            &self.side_panel,
            terminal_width,
            terminal_height,
            self.diagram_pane_ratio,
            has_protocol,
            self.centered,
        );
    }

    // ==================== Debug Socket Methods ====================

    /// Enable debug socket and return the broadcast receiver
    /// Call this before run() to enable debug event broadcasting
    pub fn enable_debug_socket(&mut self) -> tokio::sync::broadcast::Receiver<backend::DebugEvent> {
        let (tx, rx) = tokio::sync::broadcast::channel(256);
        self.debug_tx = Some(tx);
        rx
    }

    /// Broadcast a debug event to connected clients (if debug socket enabled)
    pub(super) fn broadcast_debug(&self, event: backend::DebugEvent) {
        if let Some(ref tx) = self.debug_tx {
            let _ = tx.send(event); // Ignore errors (no receivers)
        }
    }

    /// Create a full state snapshot for debug socket
    pub fn create_debug_snapshot(&self) -> backend::DebugEvent {
        use backend::{DebugEvent, DebugMessage};

        DebugEvent::StateSnapshot {
            display_messages: self
                .display_messages
                .iter()
                .map(|m| DebugMessage {
                    role: m.role.clone(),
                    content: m.content.clone(),
                    tool_calls: m.tool_calls.clone(),
                    duration_secs: m.duration_secs,
                    title: m.title.clone(),
                    tool_data: m.tool_data.clone(),
                })
                .collect(),
            streaming_text: self.streaming.streaming_text.clone(),
            streaming_tool_calls: self.streaming_tool_calls.clone(),
            input: self.input.clone(),
            cursor_pos: self.cursor_pos,
            is_processing: self.is_processing,
            scroll_offset: self.scroll_offset,
            status: format!("{:?}", self.status),
            provider_name: self.provider.name().to_string(),
            provider_model: self.provider.model().to_string(),
            mcp_servers: self
                .mcp_server_names
                .iter()
                .map(|(name, _)| name.clone())
                .collect(),
            skills: self
                .current_skills_snapshot()
                .list()
                .iter()
                .map(|s| s.name.clone())
                .collect(),
            session_id: self.provider_session_id.clone(),
            input_tokens: self.streaming.streaming_input_tokens,
            output_tokens: self.streaming.streaming_output_tokens,
            cache_read_input_tokens: self.streaming.streaming_cache_read_tokens,
            cache_creation_input_tokens: self.streaming.streaming_cache_creation_tokens,
            queued_messages: self.queued_messages.clone(),
        }
    }

    /// Start debug socket listener task
    /// Returns a JoinHandle for the listener task
    pub fn start_debug_socket_listener(
        &self,
        mut rx: tokio::sync::broadcast::Receiver<backend::DebugEvent>,
    ) -> tokio::task::JoinHandle<()> {
        use crate::alphacode_tui::transport::Listener;
        use tokio::io::AsyncWriteExt;

        let socket_path = Self::debug_socket_path();
        let initial_snapshot = self.create_debug_snapshot();

        tokio::spawn(async move {
            // Clean up old socket
            let _ = std::fs::remove_file(&socket_path);

            #[cfg(windows)]
            let mut listener = match Listener::bind(&socket_path) {
                Ok(l) => l,
                Err(e) => {
                    crate::logging::error(&format!("Failed to bind debug socket: {}", e));
                    return;
                }
            };
            #[cfg(not(windows))]
            let listener = match Listener::bind(&socket_path) {
                Ok(l) => l,
                Err(e) => {
                    crate::logging::error(&format!("Failed to bind debug socket: {}", e));
                    return;
                }
            };

            // Restrict TUI debug socket to owner-only.
            let _ = crate::platform::set_permissions_owner_only(&socket_path);

            // Accept connections and forward events
            let clients: std::sync::Arc<tokio::sync::Mutex<Vec<crate::transport::WriteHalf>>> =
                std::sync::Arc::new(tokio::sync::Mutex::new(Vec::new()));

            let clients_clone = clients.clone();

            // Spawn event broadcaster
            let broadcast_handle = tokio::spawn(async move {
                while let Ok(event) = rx.recv().await {
                    let json = match serde_json::to_string(&event) {
                        Ok(j) => j + "\n",
                        Err(_) => continue,
                    };
                    let bytes = json.as_bytes();

                    let mut clients = clients_clone.lock().await;
                    let mut to_remove = Vec::new();

                    for (i, writer) in clients.iter_mut().enumerate() {
                        if writer.write_all(bytes).await.is_err() {
                            to_remove.push(i);
                        }
                    }

                    // Remove disconnected clients (reverse order to preserve indices)
                    for i in to_remove.into_iter().rev() {
                        clients.swap_remove(i);
                    }
                }
            });

            // Accept new connections
            while let Ok((stream, _)) = listener.accept().await {
                let (_, writer) = stream.into_split();
                let mut writer = writer;

                let snapshot_json =
                    serde_json::to_string(&initial_snapshot).unwrap_or_default() + "\n";
                if writer.write_all(snapshot_json.as_bytes()).await.is_ok() {
                    clients.lock().await.push(writer);
                }
            }

            broadcast_handle.abort();
            let _ = std::fs::remove_file(&socket_path);
        })
    }

    /// Get the debug socket path
    pub fn debug_socket_path() -> std::path::PathBuf {
        crate::storage::runtime_dir().join("alphacode-debug.sock")
    }
}

/// Build the `/skills` report: currently loaded skills (marking the active one)
/// plus the curated list of alphacode-endorsed skills (marking which are installed).
fn build_skills_report(app: &App) -> String {
    let mut out = String::new();

    let active = app.active_skill().map(|s| s.to_string());

    // Loaded skills. In remote mode we only have names; locally we have full
    // skill metadata (description + path).
    out.push_str("Loaded skills\n");
    if app.is_remote && !app.remote_skills.is_empty() {
        let mut names = app.remote_skills.clone();
        names.sort();
        for name in &names {
            let marker = if active.as_deref() == Some(name.as_str()) {
                " (active)"
            } else {
                ""
            };
            out.push_str(&format!("- /{}{}\n", name, marker));
        }
    } else {
        let snapshot = app.current_skills_snapshot();
        let mut skills = snapshot.list();
        skills.sort_by(|a, b| a.name.cmp(&b.name));
        if skills.is_empty() {
            out.push_str(
                "- none loaded\n  Add skills under ~/.alphacode/skills/<name>/SKILL.md or ./.alphacode/skills/<name>/SKILL.md\n",
            );
        } else {
            for skill in skills {
                let marker = if active.as_deref() == Some(skill.name.as_str()) {
                    " (active)"
                } else {
                    ""
                };
                out.push_str(&format!("- /{}{}\n", skill.name, marker));
                out.push_str(&format!("    {}\n", skill.description));
                out.push_str(&format!("    path: {}\n", skill.path.display()));
            }
        }
    }

    // Endorsed skills, marking which are installed. Build the installed set in a
    // remote-aware way (the inherent `available_skills()` ignores remote skills).
    let installed: std::collections::HashSet<String> =
        if app.is_remote && !app.remote_skills.is_empty() {
            app.remote_skills.iter().cloned().collect()
        } else {
            app.current_skills_snapshot()
                .list()
                .iter()
                .map(|s| s.name.clone())
                .collect()
        };
    out.push_str("\nEndorsed skills (recommended by alphacode)\n");
    // Group by category, preserving first-seen category order.
    let mut category_order: Vec<&str> = Vec::new();
    for endorsed in crate::skill::endorsed_skills() {
        if !category_order.contains(&endorsed.category) {
            category_order.push(endorsed.category);
        }
    }
    for category in category_order {
        let installed_in_category = crate::skill::endorsed_skills()
            .iter()
            .filter(|e| e.category == category && installed.contains(e.name))
            .count();
        let total_in_category = crate::skill::endorsed_skills()
            .iter()
            .filter(|e| e.category == category)
            .count();
        out.push_str(&format!(
            "\n  {} ({}/{} installed)\n",
            category, installed_in_category, total_in_category
        ));
        for endorsed in crate::skill::endorsed_skills()
            .iter()
            .filter(|e| e.category == category)
        {
            let is_installed = installed.contains(endorsed.name);
            let status = if is_installed {
                "installed"
            } else {
                "not installed"
            };
            out.push_str(&format!("  - /{} [{}]\n", endorsed.name, status));
            out.push_str(&format!("      {}\n", endorsed.description));
            out.push_str(&format!("      source: {}\n", endorsed.source));
            if !is_installed && let Some(install) = endorsed.install {
                out.push_str(&format!("      install: {}\n", install));
            }
        }
    }

    out.push_str("\nActivate a skill by typing its slash command (e.g. /optimization).\n");
    out.push_str("Manage skills with the skill_manage tool (list/load/read/reload).\n");
    out.push_str(
        "NVIDIA CUDA-X skills come from the official catalog at https://github.com/NVIDIA/skills.\n",
    );

    out.trim_end().to_string()
}

pub(super) fn handle_info_command(app: &mut App, trimmed: &str) -> bool {
    if trimmed == "/skills" {
        // Sync from disk first so skills added by agent-side `skill_manage
        // reload_all` (which only updates the server process registry) show up
        // without a restart (issue #431).
        app.refresh_skills_snapshot();
        app.push_display_message(
            DisplayMessage::system(build_skills_report(app)).with_title("Skills"),
        );
        app.set_status_notice("Skills");
        return true;
    }

    if trimmed == "/version" {
        let version = crate::alphacode_build_meta::version();
        let is_canary = if app.session.is_canary {
            " (canary/self-dev)"
        } else {
            ""
        };
        let mut content = format!("alphacode client: {}{}", version, is_canary);
        if app.is_remote {
            content.push_str("\nmode: remote/shared-server");
            let server_label = match (&app.remote_server_icon, &app.remote_server_short_name) {
                (Some(icon), Some(name)) => format!("{} {}", icon, name),
                (None, Some(name)) => name.clone(),
                _ => "connected server".to_string(),
            };
            content.push_str(&format!("\nserver: {}", server_label));
            content.push_str(&format!(
                "\nserver version: {}",
                app.remote_server_version
                    .as_deref()
                    .unwrap_or("unknown until history sync")
            ));
            if app.remote_server_has_update.unwrap_or(false) {
                content.push_str(
                    "\nstatus: server is older or differs from installed stable/current; reload recommended",
                );
            } else {
                content.push_str(
                    "\nstatus: server matches installed channel or no newer binary is known",
                );
            }
        } else {
            content.push_str("\nmode: local/in-process");
        }
        app.push_display_message(DisplayMessage {
            role: "system".to_string(),
            content,
            tool_calls: vec![],
            duration_secs: None,
            title: None,
            tool_data: None,
        });
        return true;
    }

    if trimmed == "/changelog" {
        app.changelog_scroll = Some(0);
        app.set_status_notice("Changelog");
        return true;
    }

    if trimmed == "/cache" || trimmed.starts_with("/cache ") {
        let arg = trimmed.strip_prefix("/cache").unwrap_or("").trim();
        match arg {
            "stats" | "status" => {
                app.push_display_message(DisplayMessage {
                    role: "usage".to_string(),
                    content: format_cache_stats(app),
                    tool_calls: vec![],
                    duration_secs: None,
                    title: Some("KV cache stats".to_string()),
                    tool_data: None,
                });
                app.set_status_notice("Cache stats");
            }
            "1h" | "1hour" | "extended" => {
                crate::provider::anthropic::set_cache_ttl_1h(true);
                app.push_display_message(DisplayMessage::system(
                    "Cache TTL set to 1 hour. Cache writes cost 2x base input tokens.".to_string(),
                ));
            }
            "5m" | "5min" | "default" | "reset" => {
                crate::provider::anthropic::set_cache_ttl_1h(false);
                app.push_display_message(DisplayMessage::system(
                    "Cache TTL set to 5 minutes.".to_string(),
                ));
            }
            "" => {
                let current = crate::provider::anthropic::is_cache_ttl_1h();
                let new_state = !current;
                crate::provider::anthropic::set_cache_ttl_1h(new_state);
                let msg = if new_state {
                    "Cache TTL toggled to 1 hour. Cache writes cost 2x base input tokens.\nUse /cache 5m to revert."
                } else {
                    "Cache TTL toggled to 5 minutes.\nUse /cache 1h to extend."
                };
                app.push_display_message(DisplayMessage::system(msg.to_string()));
            }
            _ => {
                app.push_display_message(DisplayMessage::error(
                    "Usage: /cache (toggle), /cache stats, /cache 1h (1 hour), /cache 5m (default)"
                        .to_string(),
                ));
            }
        }
        return true;
    }

    if trimmed == "/info" {
        let version = crate::alphacode_build_meta::version();
        let terminal_size = crossterm::terminal::size()
            .map(|(w, h)| format!("{}x{}", w, h))
            .unwrap_or_else(|_| "unknown".to_string());
        let cwd = std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "unknown".to_string());

        let turn_count = app
            .display_messages
            .iter()
            .filter(|m| m.role == "user")
            .count();

        let session_duration = chrono::Utc::now().signed_duration_since(app.session.created_at);
        let duration_str = if session_duration.num_hours() > 0 {
            format!(
                "{}h {}m",
                session_duration.num_hours(),
                session_duration.num_minutes() % 60
            )
        } else if session_duration.num_minutes() > 0 {
            format!("{}m", session_duration.num_minutes())
        } else {
            format!("{}s", session_duration.num_seconds())
        };

        let mut info = String::new();
        info.push_str(&format!("Version: {}\n", version));
        info.push_str(&format!(
            "Session: {} ({})\n",
            app.session.short_name.as_deref().unwrap_or("unnamed"),
            app.session.id.chars().take(8).collect::<String>()
        ));
        info.push_str(&format!(
            "Duration: {} ({} turns)\n",
            duration_str, turn_count
        ));
        info.push_str(&format!(
            "Tokens: ↑{} ↓{}\n",
            app.token_accounting.total_input_tokens, app.token_accounting.total_output_tokens
        ));
        info.push_str(&format!("Terminal: {}\n", terminal_size));
        info.push_str(&format!("CWD: {}\n", cwd));
        info.push_str(&format!(
            "Features: memory={}, swarm={}\n",
            if app.memory_enabled { "on" } else { "off" },
            if app.swarm_enabled { "on" } else { "off" }
        ));

        if let Some(ref model) = app.remote_provider_model {
            info.push_str(&format!(
                "Model: {}\n",
                crate::alphacode_tui::tui::app::helpers::model_names::canonical_model_display_name(
                    model
                )
            ));
        }
        if let Some(ref provider_id) = app.provider_session_id {
            info.push_str(&format!(
                "Provider Session: {}...\n",
                crate::alphacode_core::util::truncate_str(provider_id, 16)
            ));
        }

        if app.session.is_canary {
            info.push_str("\nSelf-Dev Mode: enabled\n");
            if let Some(ref build) = app.session.testing_build {
                info.push_str(&format!("Testing Build: {}\n", build));
            }
        }

        if app.is_remote {
            info.push_str("\nRemote Mode: connected\n");
            if let Some(count) = app.remote_client_count {
                info.push_str(&format!("Connected Clients: {}\n", count));
            }
        }

        app.push_display_message(DisplayMessage {
            role: "system".to_string(),
            content: info,
            tool_calls: vec![],
            duration_secs: None,
            title: None,
            tool_data: None,
        });
        return true;
    }

    if trimmed == "/context" {
        let cwd = std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "unknown".to_string());
        let terminal_size = crossterm::terminal::size()
            .map(|(w, h)| format!("{}x{}", w, h))
            .unwrap_or_else(|_| "unknown".to_string());
        let active_session_id = app
            .active_client_session_id()
            .unwrap_or(app.session.id.as_str())
            .to_string();
        let context = app.context_info();
        let todos = crate::todo::load_todos(active_session_id.as_str()).unwrap_or_default();

        let (provider_name, model_name, reasoning_effort, service_tier, transport, total_tokens) =
            if app.is_remote {
                (
                    app.remote_provider_name
                        .clone()
                        .unwrap_or_else(|| app.provider.name().to_string()),
                    app.remote_provider_model
                        .clone()
                        .unwrap_or_else(|| app.provider.model()),
                    app.remote_reasoning_effort.clone(),
                    app.remote_service_tier.clone(),
                    app.remote_transport.clone(),
                    app.remote_total_tokens,
                )
            } else {
                (
                    app.provider.name().to_string(),
                    app.provider.model(),
                    app.provider.reasoning_effort(),
                    app.provider.service_tier(),
                    app.provider.transport(),
                    Some((
                        app.token_accounting.total_input_tokens,
                        app.token_accounting.total_output_tokens,
                    )),
                )
            };

        let compaction_summary = if app.provider.supports_compaction() {
            let manager = app.registry.compaction();
            if let Ok(manager) = manager.try_read() {
                let provider_messages = app.materialized_provider_messages();
                let stats = manager.stats_with(&provider_messages);
                let mode = if app.is_remote {
                    app.remote_compaction_mode
                        .as_ref()
                        .map(|mode| mode.as_str().to_string())
                        .unwrap_or_else(|| "unknown".to_string())
                } else {
                    manager.mode().as_str().to_string()
                };
                let summary_kind = match app.session.compaction.as_ref() {
                    Some(state) if state.openai_encrypted_content.is_some() => {
                        "native/openai-encrypted"
                    }
                    Some(_) => "summary-text",
                    None => "none",
                };
                format!(
                    "- supported: yes\n- mode: {}\n- alphacode-managed: {}\n- active summary: {} ({})\n- compacted messages: {}\n- active messages: {}\n- summary chars: {}\n- estimated tokens: {}\n- effective tokens: {}\n- observed tokens: {}\n- usage: {:.1}%\n- compacting now: {}\n- budget: {}",
                    mode,
                    if app.provider.uses_alphacode_compaction() {
                        "yes"
                    } else {
                        "no"
                    },
                    if stats.has_summary { "yes" } else { "no" },
                    summary_kind,
                    manager.compacted_count(),
                    stats.active_messages,
                    manager.summary_chars(),
                    stats.token_estimate,
                    stats.effective_tokens,
                    stats
                        .observed_input_tokens
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "n/a".to_string()),
                    stats.context_usage * 100.0,
                    if stats.is_compacting { "yes" } else { "no" },
                    manager.token_budget(),
                )
            } else {
                "- supported: yes\n- state: unavailable (compaction manager busy)".to_string()
            }
        } else {
            "- supported: no".to_string()
        };

        let pending_images = app.pending_images.len();
        let queued_messages = app.queued_messages.len();
        let soft_interrupts = app.pending_soft_interrupts.len();
        let side_panel_pages = app.side_panel.pages.len();
        let focused_side_panel = app.side_panel.focused_page_id.as_deref().unwrap_or("none");

        let mut todo_lines = String::new();
        if todos.is_empty() {
            todo_lines.push_str("- none\n");
        } else {
            for todo in todos.iter().take(8) {
                let (confidence_label, confidence) = if todo.status == "completed" {
                    ("done", todo.completion_confidence.or(todo.confidence))
                } else {
                    ("confidence", todo.confidence)
                };
                let confidence = confidence
                    .map(|score| format!("{}%", score))
                    .unwrap_or_else(|| "?".to_string());
                todo_lines.push_str(&format!(
                    "- [{}|{}|{} {}] {}\n",
                    todo.status, todo.priority, confidence_label, confidence, todo.content
                ));
            }
            if todos.len() > 8 {
                todo_lines.push_str(&format!("- … {} more\n", todos.len() - 8));
            }
        }

        let mut context_report = String::new();
        context_report.push_str("Session Context\n\n");
        context_report.push_str("Runtime\n");
        context_report.push_str(&format!("- session id: {}\n", active_session_id));
        context_report.push_str(&format!("- session name: {}\n", app.session.display_name()));
        context_report.push_str(&format!(
            "- mode: {}{}{}\n",
            if app.is_remote { "remote" } else { "local" },
            if app.is_replay { ", replay" } else { "" },
            if app.session.is_canary {
                ", self-dev"
            } else {
                ""
            }
        ));
        context_report.push_str(&format!("- provider: {}\n", provider_name));
        context_report.push_str(&format!(
            "- model: {}\n",
            crate::alphacode_tui::tui::app::helpers::model_names::canonical_model_display_name(
                &model_name
            )
        ));
        context_report.push_str(&format!(
            "- reasoning effort: {}\n",
            reasoning_effort.as_deref().unwrap_or("default")
        ));
        context_report.push_str(&format!(
            "- service tier: {}\n",
            service_tier.as_deref().unwrap_or("default")
        ));
        context_report.push_str(&format!(
            "- transport: {}\n",
            transport.as_deref().unwrap_or("default")
        ));
        context_report.push_str(&format!("- cwd: {}\n", cwd));
        context_report.push_str(&format!("- terminal: {}\n", terminal_size));
        context_report.push_str(&format!(
            "- features: memory={}, swarm={}\n",
            if app.memory_enabled { "on" } else { "off" },
            if app.swarm_enabled { "on" } else { "off" }
        ));
        context_report.push_str(&format!(
            "- processing: {}\n",
            match &app.status {
                ProcessingStatus::Idle => "idle".to_string(),
                ProcessingStatus::Sending => "sending".to_string(),
                ProcessingStatus::Connecting(phase) => format!("connecting ({})", phase),
                ProcessingStatus::Thinking(_) => "thinking".to_string(),
                ProcessingStatus::Streaming => "streaming".to_string(),
                ProcessingStatus::WaitingForNetwork { listener } =>
                    format!("waiting for network ({})", listener),
                ProcessingStatus::RunningTool(name) => format!("running tool ({})", name),
            }
        ));
        if let Some((input, output)) = total_tokens {
            context_report.push_str(&format!("- session tokens: ↑{} ↓{}\n", input, output));
        }
        context_report.push_str("\nPrompt / Context Composition\n");
        context_report.push_str(&format!(
            "- total chars: {} (~{} tokens)\n",
            context.total_chars,
            context.estimated_tokens()
        ));
        context_report.push_str(&format!(
            "- prompt prefix before any user text: {} chars (~{} tokens)\n- tool definitions only: {} chars (~{} tokens)\n",
            context.prompt_prefix_chars(),
            context.prompt_prefix_tokens(),
            context.tool_defs_chars,
            context.tool_definition_tokens(),
        ));
        context_report.push_str(&format!(
            "- system prompt: {} chars\n- session context: {} chars\n- project AGENTS.md: {} ({})\n- global ~/AGENTS.md: {} ({})\n- prompt overlays: {} chars\n- preferred tools: {} chars\n- skills section: {} chars\n- self-dev section: {} chars\n- memory section: {} chars\n- tool definitions: {} chars across {} tools\n- user messages: {} chars across {} messages\n- assistant messages: {} chars across {} messages\n- tool calls: {} chars across {} calls\n- tool results: {} chars across {} results\n",
            context.system_prompt_chars,
            context.session_context_chars,
            if context.has_project_agents_md { "loaded" } else { "not loaded" },
            context.project_agents_md_chars,
            if context.has_global_agents_md { "loaded" } else { "not loaded" },
            context.global_agents_md_chars,
            context.prompt_overlay_chars,
            context.preferred_tools_chars,
            context.skills_chars,
            context.selfdev_chars,
            context.memory_chars,
            context.tool_defs_chars,
            context.tool_defs_count,
            context.user_messages_chars,
            context.user_messages_count,
            context.assistant_messages_chars,
            context.assistant_messages_count,
            context.tool_calls_chars,
            context.tool_calls_count,
            context.tool_results_chars,
            context.tool_results_count,
        ));
        context_report.push_str("\nCompaction\n");
        context_report.push_str(&compaction_summary);
        context_report.push_str("\n\nSession State\n");
        context_report.push_str(&format!(
            "- queued followups: {}\n- interleave pending: {}\n- soft interrupts pending: {}\n- pasted snippets buffered: {}\n- pending images: {}\n- active skill: {}\n- autonomy mode: {}\n- subagent status: {}\n- provider session id: {}\n- status notice: {}\n- last stream error: {}\n- stashed input: {}\n",
            queued_messages,
            if app.interleave_message.is_some() { "yes" } else { "no" },
            soft_interrupts,
            app.pasted_contents.len(),
            pending_images,
            app.active_skill.as_deref().unwrap_or("none"),
            app.improve_mode
                .map(|mode| mode.status_label())
                .unwrap_or("inactive"),
            app.subagent_status.as_deref().unwrap_or("idle"),
            app.provider_session_id.as_deref().unwrap_or("none"),
            app.status_notice()
                .as_deref()
                .unwrap_or("none"),
            app.last_stream_error.as_deref().unwrap_or("none"),
            if app.stashed_input.is_some() { "yes" } else { "no" },
        ));
        context_report.push_str("\nTodos\n");
        context_report.push_str(&todo_lines);
        context_report.push_str("\nSide Panel\n");
        context_report.push_str(&format!(
            "- pages: {}\n- focused page: {}\n",
            side_panel_pages, focused_side_panel
        ));

        if let Some(page) = app.side_panel.focused_page() {
            context_report.push_str(&format!(
                "- focused title: {}\n- focused source: {} ({})\n- focused content chars: {}\n",
                page.title,
                page.source.as_str(),
                page.format.as_str(),
                page.content.len(),
            ));
        }

        if app.swarm_enabled {
            context_report.push_str("\nSwarm\n");
            context_report.push_str(&format!(
                "- plan items: {}\n- remote members: {}\n- connected clients: {}\n",
                app.swarm_plan_items.len(),
                app.remote_swarm_members.len(),
                app.remote_client_count
                    .map(|count| count.to_string())
                    .unwrap_or_else(|| "n/a".to_string()),
            ));
        }

        app.push_display_message(DisplayMessage::system(context_report).with_title("Context"));
        return true;
    }

    false
}

#[path = "state_ui/reload_input.rs"]
mod reload_input;
pub(super) use reload_input::RestoredReloadInput;

#[path = "state_ui/cache_report.rs"]
mod cache_report;
use cache_report::format_cache_stats;
