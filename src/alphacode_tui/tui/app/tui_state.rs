use super::state::SwarmTranscriptMembersCache;
use super::*;
use crate::alphacode_tui::tui::TuiState as _;
use std::cell::RefCell;
use std::hash::{Hash, Hasher};
use std::sync::Mutex;
use std::time::Duration;

const REMOTE_STARTUP_HEADER_DEBOUNCE: Duration = Duration::from_millis(400);

/// How long a routine `LoadingSession` phase may keep showing the known model
/// hint before the header falls back to the "loading session…" label. History
/// bootstrap normally lands in ~1s, so the common spawn path never flashes a
/// transient loading label; genuinely stuck loads still surface after this
/// grace period.
const REMOTE_LOADING_HEADER_GRACE: Duration = Duration::from_secs(3);

impl App {
    pub(super) fn set_remote_swarm_members(
        &mut self,
        members: Vec<crate::protocol::SwarmMemberStatus>,
    ) {
        self.remote_swarm_members = members;
        self.remote_swarm_members_revision = self.remote_swarm_members_revision.wrapping_add(1);
        *self.swarm_transcript_members_cache.borrow_mut() = None;
    }

    pub(super) fn set_batch_progress(&mut self, progress: Option<crate::bus::BatchProgress>) {
        self.batch_progress_revision = self.batch_progress_revision.wrapping_add(1);
        self.batch_progress = progress;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WidgetProviderKind {
    Anthropic,
    OpenAI,
    OpenCode,
    OpenRouter,
    CostBasedApiKey,
    Copilot,
    Gemini,
    Unknown,
}

impl WidgetProviderKind {
    fn from_provider_key(raw: Option<&str>) -> Self {
        match raw.map(|provider| provider.trim().to_ascii_lowercase()) {
            Some(provider) if provider == "openrouter" => Self::OpenRouter,
            Some(provider) if matches!(provider.as_str(), "opencode" | "opencode-go") => {
                Self::OpenCode
            }
            Some(provider)
                if matches!(
                    provider.as_str(),
                    "bedrock" | "aws-bedrock" | "azure-openai"
                ) || crate::provider_catalog::openai_compatible_profile_by_id(&provider)
                    .is_some_and(|profile| profile.requires_api_key) =>
            {
                Self::CostBasedApiKey
            }
            Some(provider) if provider == "copilot" => Self::Copilot,
            Some(provider) if provider == "gemini" => Self::Gemini,
            Some(provider) if provider == "openai" => Self::OpenAI,
            Some(provider) if matches!(provider.as_str(), "anthropic" | "claude") => {
                Self::Anthropic
            }
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WidgetRouteInfo {
    provider: WidgetProviderKind,
    is_remote: bool,
}

impl crate::alphacode_tui::tui::TuiState for App {
    fn display_messages(&self) -> &[DisplayMessage] {
        &self.display_messages
    }

    fn display_user_message_count(&self) -> usize {
        self.display_user_message_count
    }

    fn compacted_hidden_user_prompts(&self) -> usize {
        self.compacted_history_lazy.hidden_user_prompts
    }

    fn has_display_edit_tool_messages(&self) -> bool {
        self.display_edit_tool_message_count > 0
    }

    fn side_pane_images(&self) -> Vec<crate::session::RenderedImage> {
        if self.is_remote {
            self.remote_side_pane_images.clone()
        } else {
            // Native generated images are available before their visual-context
            // blocks are persisted to the session. Prefer those live, anchored
            // copies and merge in the remaining persisted images.
            let mut images = self.remote_side_pane_images.clone();
            for image in crate::session::render_images(&self.session) {
                let already_present = images.iter().any(|existing| {
                    existing.media_type == image.media_type && existing.data == image.data
                });
                if !already_present {
                    images.push(image);
                }
            }
            images
        }
    }

    fn side_pane_images_signature(&self) -> (usize, u64) {
        // Recomputing the signature walks (and in local mode re-renders) every
        // image payload. Cache it until an image mutation explicitly invalidates
        // it; ordinary text/tool transcript updates do not change the image set.
        if let Some(signature) = self.side_pane_images_signature_cache.get() {
            return signature;
        }
        use std::hash::Hasher;
        let images = self.side_pane_images();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for image in &images {
            crate::alphacode_tui::tui::hash_rendered_image_signature_fields(image, &mut hasher);
        }
        let signature = (images.len(), hasher.finish());
        self.side_pane_images_signature_cache.set(Some(signature));
        signature
    }

    fn display_messages_version(&self) -> u64 {
        self.display_messages_version
    }

    fn streaming_text(&self) -> &str {
        &self.streaming.streaming_text
    }

    fn streaming_text_version(&self) -> u64 {
        self.streaming.streaming_text_version
    }

    fn streaming_text_rewrite_version(&self) -> u64 {
        self.streaming.streaming_text_rewrite_version
    }

    fn input(&self) -> &str {
        &self.input
    }

    fn cursor_pos(&self) -> usize {
        self.cursor_pos
    }

    fn input_selection_range(&self) -> Option<(usize, usize)> {
        App::input_selection_range(self)
    }

    fn has_active_mention(&self) -> bool {
        App::active_mention(self).is_some()
    }

    fn input_history_completion_suffix(&self, max_width: usize) -> Option<String> {
        App::input_history_completion_suffix(self, max_width)
    }

    fn is_processing(&self) -> bool {
        self.is_processing || self.pending_queued_dispatch || self.split_launch_in_flight()
    }

    fn queued_messages(&self) -> &[String] {
        &self.queued_messages
    }

    fn interleave_message(&self) -> Option<&str> {
        self.interleave_message.as_deref()
    }

    fn pending_soft_interrupts(&self) -> &[String] {
        &self.pending_soft_interrupts
    }

    fn scroll_offset(&self) -> usize {
        self.scroll_offset
    }

    fn auto_scroll_paused(&self) -> bool {
        self.auto_scroll_paused
    }

    fn scroll_page_down_key_label(&self) -> String {
        crate::alphacode_tui_core::keybind::format_binding(&self.scroll_keys.page_down)
    }

    fn scrollbar_drag_active(&self) -> bool {
        self.scrollbar_drag_rows.is_some()
    }

    fn pending_history_anchor_lines_from_bottom(&self) -> Option<usize> {
        self.pending_history_anchor
            .map(|anchor| anchor.lines_from_bottom)
    }

    fn chat_overscroll_active(&self) -> bool {
        self.chat_overscroll_active()
    }

    fn chat_overscroll_pinned(&self) -> bool {
        matches!(
            self.overscroll_status_mode,
            crate::config::OverscrollStatusMode::On
        )
    }

    fn chat_overscroll_remaining(&self) -> Option<f32> {
        self.chat_overscroll_remaining()
    }

    fn copy_selection_edge_autoscroll_active(&self) -> bool {
        self.copy_selection_edge_autoscroll.is_some() && self.copy_selection_dragging
    }

    fn provider_name(&self) -> String {
        if self.is_remote {
            self.remote_header_provider_name().unwrap_or_default()
        } else {
            self.remote_provider_name
                .clone()
                .unwrap_or_else(|| self.provider.display_name())
        }
    }

    fn provider_model(&self) -> String {
        let model = if self.is_remote {
            self.remote_header_provider_model()
                .unwrap_or_else(|| "connecting to server…".to_string())
        } else {
            self.remote_provider_model
                .clone()
                .unwrap_or_else(|| self.provider.model().to_string())
        };
        crate::alphacode_tui::tui::app::helpers::model_names::canonical_model_display_name(&model)
    }

    fn upstream_provider(&self) -> Option<String> {
        self.upstream_provider.clone()
    }

    fn connection_type(&self) -> Option<String> {
        self.connection_type.clone()
    }

    fn status_detail(&self) -> Option<String> {
        self.status_detail.clone()
    }

    fn mcp_servers(&self) -> Vec<(String, usize)> {
        self.mcp_server_names.clone()
    }

    fn available_skills(&self) -> Vec<String> {
        if self.is_remote && !self.remote_skills.is_empty() {
            self.remote_skills.clone()
        } else {
            self.current_skills_snapshot()
                .list()
                .iter()
                .map(|s| s.name.clone())
                .collect()
        }
    }

    fn streaming_tokens(&self) -> (u64, u64) {
        (
            self.streaming.streaming_input_tokens,
            self.streaming.streaming_output_tokens,
        )
    }

    fn streaming_cache_tokens(&self) -> (Option<u64>, Option<u64>) {
        (
            self.streaming.streaming_cache_read_tokens,
            self.streaming.streaming_cache_creation_tokens,
        )
    }

    fn output_tps(&self) -> Option<f32> {
        if !self.is_processing
            || !(matches!(self.status, ProcessingStatus::Streaming)
                || (matches!(self.status, ProcessingStatus::Thinking(_))
                    && self.streaming.streaming_tps_start.is_some()))
        {
            return None;
        }
        self.compute_streaming_tps()
    }

    fn output_tps_is_estimated(&self) -> bool {
        self.streaming_tps_is_estimated()
    }

    fn streaming_tool_calls(&self) -> Vec<ToolCall> {
        self.streaming_tool_calls.clone()
    }

    fn update_cost(&mut self) {
        self.update_cost_impl()
    }

    fn elapsed(&self) -> Option<std::time::Duration> {
        if let Some(d) = self.replay_elapsed_override {
            return Some(d);
        }
        if self.is_processing() {
            let elapsed = self
                .visible_turn_started
                .or(self.processing_started)
                .map(|t| t.elapsed());
            if elapsed.is_some() {
                return elapsed;
            }
        }
        self.split_launch_in_flight()
            .then(|| self.pending_split_started_at.map(|t| t.elapsed()))
            .flatten()
    }

    fn status(&self) -> ProcessingStatus {
        if self.pending_queued_dispatch || self.split_launch_in_flight() {
            ProcessingStatus::Sending
        } else {
            self.status.clone()
        }
    }

    fn connection_phase_elapsed(&self) -> Option<std::time::Duration> {
        // Fall back to the whole-turn elapsed only if we somehow entered a
        // connecting status without recording a phase start.
        self.connection_phase_started
            .map(|t| t.elapsed())
            .or_else(|| self.elapsed())
    }

    fn command_suggestions(&self) -> Vec<(String, &'static str)> {
        App::command_suggestions(self)
    }

    fn advance_command_suggestions_epoch(&self) {
        App::advance_command_suggestions_epoch(self)
    }

    fn command_suggestion_selected(&self) -> usize {
        self.command_suggestion_selected
    }

    fn prompt_history_search(&self) -> Option<crate::alphacode_tui::tui::PromptHistorySearchView> {
        self.prompt_history_search_view()
    }

    fn prompt_history_search_cursor(&self) -> Option<usize> {
        self.prompt_history_search
            .as_ref()
            .map(|state| state.query_cursor)
    }

    fn transcript_search(&self) -> Option<crate::alphacode_tui::tui::TranscriptSearchView> {
        self.transcript_search_view()
    }

    fn transcript_search_cursor(&self) -> Option<usize> {
        self.transcript_search
            .as_ref()
            .map(|state| state.query_cursor)
    }

    fn transcript_search_index(
        &self,
    ) -> Option<&std::cell::RefCell<crate::alphacode_tui::tui::TranscriptSearchIndex>> {
        self.transcript_search.as_ref().map(|state| &state.index)
    }

    fn active_skill(&self) -> Option<String> {
        self.active_skill.clone()
    }

    fn subagent_status(&self) -> Option<String> {
        self.subagent_status.clone()
    }

    fn active_work_tasks(&self) -> Vec<(String, &'static str)> {
        if !self.is_processing {
            return Vec::new();
        }
        let mut tasks = Vec::new();

        // Where a coordinator prompt is busy spawning/reporting, that state
        // leads the ribbon.
        if let Some(status) = self.subagent_status.clone() {
            tasks.push((status, "info"));
        }

        // Batch fan-out progress is the "N agents working" case: show the
        // aggregate, then the individual sub-calls that are still running.
        if let Some(progress) = self.batch_progress.as_ref() {
            tasks.push((
                format!("batch {}/{}", progress.completed, progress.total),
                "task",
            ));
            for call in progress.running.iter().take(2) {
                tasks.push((format!("· {}", call.name), "running"));
            }
        }

        // The in-flight ad hoc tool call the agent is waiting on.
        if tasks.is_empty()
            && let Some(call) = self.streaming_tool_calls().last()
        {
            tasks.push((format!("running {}", call.name), "running"));
        }

        let queued = self.queued_messages().len();
        if queued > 0 {
            tasks.push((format!("{queued} queued"), "queued"));
        }

        tasks
    }

    fn batch_progress(&self) -> Option<&crate::bus::BatchProgress> {
        self.batch_progress.as_ref()
    }

    fn batch_progress_revision(&self) -> Option<u64> {
        Some(self.batch_progress_revision)
    }

    fn time_since_activity(&self) -> Option<std::time::Duration> {
        if let Some(last_activity) = self.last_stream_activity {
            return Some(last_activity.elapsed());
        }

        // Restored/resumed clients often have a full transcript but no stream event in this
        // process yet. Treat those as already idle so reopening many historical sessions does not
        // spend the first warm-up window rerendering large static transcripts at idle FPS.
        if !self.display_messages.is_empty() && !self.is_processing {
            return Some(
                crate::alphacode_tui::tui::REDRAW_DEEP_IDLE_AFTER
                    + std::time::Duration::from_secs(1),
            );
        }

        Some(self.app_started.elapsed())
    }

    fn client_focused(&self) -> bool {
        App::client_focused(self)
    }

    fn time_since_user_interaction(&self) -> Option<std::time::Duration> {
        self.last_user_interaction.map(|at| at.elapsed())
    }

    fn stream_message_ended(&self) -> bool {
        self.stream_message_ended
    }

    fn has_pending_mouse_scroll_animation(&self) -> bool {
        self.mouse_scroll_queue != 0
    }

    fn total_session_tokens(&self) -> Option<(u64, u64)> {
        // In remote mode, use tokens from server
        // Independent mode doesn't currently track total tokens
        self.remote_total_tokens
    }

    fn session_compaction_count(&self) -> usize {
        if self.is_remote || !self.provider.uses_alphacode_compaction() {
            return 0;
        }
        self.registry
            .compaction()
            .try_read()
            .ok()
            .map(|manager| manager.compacted_count())
            .unwrap_or(0)
    }

    fn is_remote_mode(&self) -> bool {
        self.is_remote
    }

    fn is_canary(&self) -> bool {
        if self.is_remote {
            self.remote_is_canary.unwrap_or(self.session.is_canary)
        } else {
            self.session.is_canary
        }
    }

    fn is_replay(&self) -> bool {
        self.is_replay
    }

    fn diff_mode(&self) -> crate::config::DiffDisplayMode {
        self.diff_mode
    }

    fn current_session_id(&self) -> Option<String> {
        if self.is_remote {
            self.remote_session_id.clone()
        } else {
            Some(self.session.id.clone())
        }
    }

    fn session_display_name(&self) -> Option<String> {
        if self.is_remote {
            self.remote_session_id
                .as_ref()
                .or(self.resume_session_id.as_ref())
                .as_ref()
                .and_then(|id| crate::id::extract_session_name(id))
                .map(|s| s.to_string())
        } else {
            Some(self.session.display_name().to_string())
        }
    }

    fn server_display_name(&self) -> Option<String> {
        self.remote_server_short_name.clone().or_else(|| {
            if !self.is_remote {
                return None;
            }
            crate::registry::find_server_by_socket_sync(
                &crate::alphacode_app_core::server::socket_path(),
            )
            .map(|info| info.name)
        })
    }

    fn server_display_icon(&self) -> Option<String> {
        self.remote_server_icon.clone().or_else(|| {
            if !self.is_remote {
                return None;
            }
            crate::registry::find_server_by_socket_sync(
                &crate::alphacode_app_core::server::socket_path(),
            )
            .map(|info| info.icon)
        })
    }

    fn server_display_version(&self) -> Option<String> {
        if !self.is_remote {
            return None;
        }
        // Prefer the live version reported by the connected server (history
        // sync); fall back to the registry record so a version is available
        // even before the first history event arrives.
        self.remote_server_version.clone().or_else(|| {
            crate::registry::find_server_by_socket_sync(
                &crate::alphacode_app_core::server::socket_path(),
            )
            .map(|info| info.version)
            .filter(|version| !version.trim().is_empty())
        })
    }

    fn server_sessions(&self) -> Vec<String> {
        self.remote_sessions.clone()
    }

    fn connected_clients(&self) -> Option<usize> {
        self.remote_client_count
    }

    fn status_notice(&self) -> Option<String> {
        if !self.is_remote
            && self.provider.uses_alphacode_compaction()
            && let Ok(manager) = self.registry.compaction().try_read()
            && manager.is_compacting()
        {
            return Some(Self::format_compaction_progress_notice(
                self.app_started.elapsed(),
            ));
        }
        self.status_notice.as_ref().and_then(|(text, at)| {
            if at.elapsed() <= Duration::from_secs(3) {
                Some(text.clone())
            } else {
                None
            }
        })
    }

    fn learn_hint(&self) -> Option<String> {
        self.learn_hint.as_ref().and_then(|(text, at)| {
            // Learn-hints linger a little longer than status notices so the user
            // has time to read and register the keybinding.
            if at.elapsed() <= Duration::from_secs(8) {
                Some(text.clone())
            } else {
                None
            }
        })
    }

    fn hotkey_feedback(&self) -> Option<String> {
        self.hotkey_feedback.as_ref().and_then(|(text, at)| {
            // Long enough to read the chord and its action, short enough to
            // stay out of the way during rapid keying.
            if at.elapsed() <= Duration::from_secs(5) {
                Some(text.clone())
            } else {
                None
            }
        })
    }

    fn active_experimental_feature_notice(&self) -> Option<String> {
        self.active_experimental_feature_notice.clone()
    }

    fn remote_startup_phase_active(&self) -> bool {
        self.remote_startup_phase.is_some()
    }

    fn dictation_key_label(&self) -> Option<String> {
        self.dictation_key_label().map(|s| s.to_string())
    }

    fn animation_elapsed(&self) -> f32 {
        self.app_started.elapsed().as_secs_f32()
    }

    fn rate_limit_remaining(&self) -> Option<Duration> {
        self.rate_limit_reset.and_then(|reset_time| {
            let now = Instant::now();
            if reset_time > now {
                Some(reset_time - now)
            } else {
                None
            }
        })
    }

    fn next_prompt_new_session_armed(&self) -> bool {
        self.route_next_prompt_to_new_session
    }

    fn has_stashed_input(&self) -> bool {
        self.stashed_input.is_some()
    }

    fn context_snapshot(&self) -> crate::alphacode_tui::tui::ContextSnapshot {
        self.context_snapshot_for_display()
    }

    fn context_info(&self) -> crate::prompt::ContextInfo {
        self.context_snapshot().info.unwrap_or_default()
    }

    fn current_context_tokens(&self) -> Option<u64> {
        self.current_stream_context_tokens().or_else(|| {
            let snapshot = self.context_snapshot();
            snapshot
                .fresh
                .then_some(snapshot.info)
                .flatten()
                .and_then(|info| (info.total_chars > 0).then(|| info.estimated_tokens() as u64))
        })
    }

    fn context_limit(&self) -> Option<usize> {
        Some(self.context_limit as usize)
    }

    fn client_update_available(&self) -> bool {
        self.has_newer_binary()
    }

    fn server_update_available(&self) -> Option<bool> {
        if self.is_remote {
            self.remote_server_has_update
        } else {
            None
        }
    }

    fn info_widget_data(&self) -> crate::alphacode_tui::tui::info_widget::InfoWidgetData {
        self.info_widget_data_for_display()
    }

    fn workspace_mode_enabled(&self) -> bool {
        self.workspace_client.is_enabled()
    }

    fn workspace_map_rows(
        &self,
    ) -> Vec<crate::alphacode_tui::tui::workspace_map::VisibleWorkspaceRow> {
        let session_id = if self.is_remote {
            self.remote_session_id.as_deref()
        } else {
            Some(self.session.id.as_str())
        };
        self.workspace_client
            .visible_rows(5, session_id, self.is_processing)
    }

    fn workspace_animation_tick(&self) -> u64 {
        self.app_started.elapsed().as_millis() as u64 / 180
    }

    fn render_streaming_markdown(&self, width: usize) -> Vec<ratatui::text::Line<'static>> {
        let mut renderer = self.streaming_md_renderer.borrow_mut();
        renderer.set_width(Some(width));
        renderer
            .update_shared_with_rewrite_revision(
                &self.streaming.streaming_text,
                self.streaming.streaming_text_rewrite_version,
            )
            .as_ref()
            .clone()
    }

    /// Render the streaming markdown without deep-cloning the rendered lines.
    ///
    /// `update()` returns `Arc<Vec<Line>>` deep-cloned into a `Vec<Line>` —
    /// one clone of every `Span`/`String` in the rendered output, on **every**
    /// streaming tick. `update_shared()` hands back the shared `Arc` instead,
    /// so the tick only pays for the re-render itself.
    fn render_streaming_markdown_shared(
        &self,
        width: usize,
    ) -> std::sync::Arc<Vec<ratatui::text::Line<'static>>> {
        let mut renderer = self.streaming_md_renderer.borrow_mut();
        renderer.set_width(Some(width));
        renderer.update_shared_with_rewrite_revision(
            &self.streaming.streaming_text,
            self.streaming.streaming_text_rewrite_version,
        )
    }

    fn composer_at_top(&self) -> bool {
        crate::config::config().display.composer_at_top
    }

    fn centered_mode(&self) -> bool {
        self.centered
    }

    fn auth_status(&self) -> crate::alphacode_base::auth::AuthStatus {
        // Render path: never pay a cold credential probe on the frame thread.
        // A TTL lapse serves the previous snapshot and refreshes in the
        // background; the auth generation bump repaints the header when the
        // refreshed snapshot differs.
        crate::alphacode_base::auth::AuthStatus::check_fast_nonblocking()
    }

    fn active_dual_credential(
        &self,
        provider: crate::alphacode_provider_core::ActiveProvider,
    ) -> Option<crate::alphacode_base::auth::ActiveCredential> {
        // Reuse the same resolution the info widget uses so the header tag and
        // the widget's auth line can never disagree.
        let route = self.widget_route_info(None);
        self.dual_credential_active(route, provider)
    }

    fn diagram_mode(&self) -> crate::config::DiagramDisplayMode {
        self.diagram_mode
    }

    fn inline_swarm_gallery_active(&self) -> bool {
        if self.debug_force_inline_gallery {
            return !self.inline_swarm_members().is_empty();
        }
        self.swarm_enabled
            && matches!(
                crate::config::config().agents.swarm_spawn_mode,
                crate::config::SwarmSpawnMode::Inline
            )
            && !self.inline_swarm_members().is_empty()
    }

    fn inline_swarm_members(&self) -> Vec<crate::protocol::SwarmMemberStatus> {
        if self.debug_force_inline_gallery {
            return self.remote_swarm_members.clone();
        }
        if !self.swarm_enabled {
            return Vec::new();
        }
        // Scope the inline gallery to the subtree this session actually spawned.
        // Other sessions can share the same swarm (e.g. same repo) without this
        // session having spawned them; showing those would be noise. The spawn
        // tree is reconstructed from each member's `report_back_to_session_id`
        // parent edge.
        let self_id = if self.is_remote {
            self.remote_session_id.as_deref()
        } else {
            Some(self.session.id.as_str())
        };
        match self_id {
            Some(self_id) => filter_inline_swarm_subtree(&self.remote_swarm_members, self_id),
            // Session identity is not known yet (e.g. right after connect,
            // before the History event sets `remote_session_id`). Showing all
            // swarm members here caused the inline strip to flash on startup
            // and then disappear once the subtree filter kicked in. Hide the
            // strip until we know who we are.
            None => Vec::new(),
        }
    }

    fn swarm_members_for_transcript(
        &self,
    ) -> std::sync::Arc<Vec<crate::protocol::SwarmMemberStatus>> {
        // Memoized by `display_messages_version`. The spawned-id recovery
        // below scans every tool message's full content, which is
        // O(transcript bytes); recomputing it on every frame (it feeds the
        // body-cache key) made long swarm sessions pay a full transcript scan
        // at animation FPS. The version counter already bumps on any
        // transcript mutation, so a version match makes the memo exactly as
        // fresh as a rescan.
        //
        // The clone happens in a bound local *before* the miss arm runs:
        // a `Ref` guard produced by `borrow()` inside a `match` scrutinee
        // lives until the end of the whole match, so a `borrow_mut()` in the
        // miss arm would panic ("already borrowed") on the cold path.
        let version = self.display_messages_version;
        let session_id = if self.is_remote {
            self.remote_session_id.clone()
        } else {
            Some(self.session.id.clone())
        };
        let cached_members = self
            .swarm_transcript_members_cache
            .borrow()
            .as_ref()
            .filter(|cache| {
                cache.display_messages_version == version
                    && cache.remote_swarm_members_revision == self.remote_swarm_members_revision
                    && cache.swarm_enabled == self.swarm_enabled
                    && cache.debug_force_inline_gallery == self.debug_force_inline_gallery
                    && cache.is_remote == self.is_remote
                    && cache.session_id == session_id
            })
            .map(|cache| std::sync::Arc::clone(&cache.members));
        if let Some(members) = cached_members {
            return members;
        }

        if !self.swarm_enabled {
            let members = std::sync::Arc::new(Vec::new());
            *self.swarm_transcript_members_cache.borrow_mut() = Some(SwarmTranscriptMembersCache {
                display_messages_version: version,
                remote_swarm_members_revision: self.remote_swarm_members_revision,
                swarm_enabled: self.swarm_enabled,
                debug_force_inline_gallery: self.debug_force_inline_gallery,
                is_remote: self.is_remote,
                session_id,
                members: std::sync::Arc::clone(&members),
            });
            return members;
        }
        let cached_hit = self
            .swarm_spawned_ids_cache
            .borrow()
            .as_ref()
            .filter(|(cached_version, _)| *cached_version == version)
            .map(|(_, ids)| std::sync::Arc::clone(ids));
        let spawned_ids = match cached_hit {
            Some(ids) => ids,
            None => {
                let ids = swarm_spawned_ids_from_transcript(&self.display_messages);
                *self.swarm_spawned_ids_cache.borrow_mut() =
                    Some((version, std::sync::Arc::clone(&ids)));
                ids
            }
        };

        // Start with the ownership-scoped gallery members. Then recover any
        // exact session IDs recorded by spawn tool results. The latter remains
        // safe in shared-repository swarms and survives a missing/stale parent
        // edge in the live member snapshot.
        let mut members = self.inline_swarm_members();
        let mut included: std::collections::HashSet<String> = members
            .iter()
            .map(|member| member.session_id.clone())
            .collect();

        for member in &self.remote_swarm_members {
            if spawned_ids.contains(member.session_id.as_str())
                && included.insert(member.session_id.clone())
            {
                members.push(member.clone());
            }
        }
        let members = std::sync::Arc::new(members);
        *self.swarm_transcript_members_cache.borrow_mut() = Some(SwarmTranscriptMembersCache {
            display_messages_version: version,
            remote_swarm_members_revision: self.remote_swarm_members_revision,
            swarm_enabled: self.swarm_enabled,
            debug_force_inline_gallery: self.debug_force_inline_gallery,
            is_remote: self.is_remote,
            session_id,
            members: std::sync::Arc::clone(&members),
        });
        members
    }

    fn swarm_members_revision(&self) -> Option<u64> {
        // Match the memo inputs above so frame preparation can key on this
        // small revision instead of hashing every member's strings per frame.
        let session_id = if self.is_remote {
            self.remote_session_id.as_deref()
        } else {
            Some(self.session.id.as_str())
        };
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.display_messages_version.hash(&mut hasher);
        self.remote_swarm_members_revision.hash(&mut hasher);
        self.swarm_enabled.hash(&mut hasher);
        self.debug_force_inline_gallery.hash(&mut hasher);
        self.is_remote.hash(&mut hasher);
        session_id.hash(&mut hasher);
        Some(hasher.finish())
    }

    fn swarm_panel_selected(&self) -> usize {
        let count = self.inline_swarm_members().len();
        if count == 0 {
            0
        } else {
            self.swarm_panel_selected.min(count - 1)
        }
    }

    fn swarm_panel_focused(&self) -> bool {
        self.swarm_panel_focused
    }

    fn swarm_panel_full_page(&self) -> bool {
        self.swarm_panel_full_page && self.inline_swarm_gallery_active()
    }

    fn diagram_focus(&self) -> bool {
        self.diagram_focus
    }

    fn diagram_index(&self) -> usize {
        self.diagram_index
    }

    fn diagram_scroll(&self) -> (i32, i32) {
        (self.diagram_scroll_x, self.diagram_scroll_y)
    }

    fn diagram_pane_ratio(&self) -> u8 {
        self.animated_diagram_pane_ratio()
    }

    fn diagram_pane_ratio_user_adjusted(&self) -> bool {
        self.diagram_pane_ratio_user_adjusted
    }

    fn diagram_pane_animating(&self) -> bool {
        self.diagram_pane_anim_start
            .map(|s| s.elapsed().as_secs_f32() < Self::DIAGRAM_PANE_ANIM_DURATION)
            .unwrap_or(false)
    }

    fn diagram_pane_enabled(&self) -> bool {
        self.diagram_pane_enabled
    }

    fn diagram_pane_position(&self) -> crate::config::DiagramPanePosition {
        self.diagram_pane_position
    }

    fn diagram_zoom(&self) -> u8 {
        self.diagram_zoom
    }
    fn diff_pane_scroll(&self) -> usize {
        self.diff_pane_scroll
    }
    fn diff_pane_scroll_x(&self) -> i32 {
        self.diff_pane_scroll_x
    }
    fn side_panel_image_zoom_percent(&self) -> u8 {
        self.side_panel_image_zoom_percent
    }
    fn diff_pane_focus(&self) -> bool {
        self.diff_pane_focus
    }
    fn side_panel(&self) -> &crate::side_panel::SidePanelSnapshot {
        &self.side_panel
    }
    fn pin_images(&self) -> bool {
        self.pin_images && !self.side_panel_user_hidden
    }

    fn inline_images_visible(&self) -> bool {
        self.inline_images_visible
    }
    fn image_expand_level(
        &self,
        image_id: u64,
    ) -> crate::alphacode_tui::tui::ui::inline_image_ui::ImageExpandLevel {
        self.expanded_images
            .get(&image_id)
            .copied()
            .unwrap_or_default()
    }
    fn expanded_images_version(&self) -> u64 {
        self.expanded_images_version
    }
    fn pinned_images_auto_hide_remaining_secs(&self) -> Option<u64> {
        if self.side_panel_user_hidden
            || self.side_panel.focused_page().is_some()
            || self.diff_mode.is_file()
        {
            return None;
        }
        self.pinned_images_auto_hide_deadline.map(|deadline| {
            deadline
                .saturating_duration_since(std::time::Instant::now())
                .as_secs()
                .saturating_add(1)
        })
    }
    fn chat_native_scrollbar(&self) -> bool {
        self.chat_native_scrollbar
    }
    fn side_panel_native_scrollbar(&self) -> bool {
        self.side_panel_native_scrollbar
    }
    fn diff_line_wrap(&self) -> bool {
        crate::config::config().display.diff_line_wrap
    }
    fn inline_interactive_state(
        &self,
    ) -> Option<&crate::alphacode_tui::tui::InlineInteractiveState> {
        self.inline_interactive_state.as_ref()
    }

    fn inline_view_state(&self) -> Option<&crate::alphacode_tui::tui::InlineViewState> {
        self.inline_view_state.as_ref()
    }

    fn changelog_scroll(&self) -> Option<usize> {
        self.changelog_scroll
    }

    fn help_scroll(&self) -> Option<usize> {
        self.help_scroll
    }
    fn help_query(&self) -> &str {
        &self.help_query
    }
    fn help_query_cursor(&self) -> usize {
        self.help_query_cursor
    }
    fn help_search_editing(&self) -> bool {
        self.help_search_editing
    }

    fn model_status_overlay(&self) -> Option<(usize, &str)> {
        self.model_status_scroll
            .map(|scroll| (scroll, self.model_status_content.as_str()))
    }

    fn config_overlay(
        &self,
    ) -> Option<&crate::alphacode_tui::tui::config_overlay::ConfigOverlayState> {
        self.config_overlay.as_ref()
    }

    fn session_picker_overlay(
        &self,
    ) -> Option<&RefCell<crate::alphacode_tui::tui::session_picker::SessionPicker>> {
        self.session_picker_overlay.as_ref()
    }

    fn login_picker_overlay(
        &self,
    ) -> Option<&RefCell<crate::alphacode_tui::tui::login_picker::LoginPicker>> {
        self.login_picker_overlay.as_ref()
    }

    fn account_picker_overlay(
        &self,
    ) -> Option<&RefCell<crate::alphacode_tui::tui::account_picker::AccountPicker>> {
        self.account_picker_overlay.as_ref()
    }

    fn usage_overlay(
        &self,
    ) -> Option<&RefCell<crate::alphacode_tui::tui::usage_overlay::UsageOverlay>> {
        self.usage_overlay.as_ref()
    }

    fn working_dir(&self) -> Option<String> {
        self.session.working_dir.clone()
    }

    fn git_branch(&self) -> Option<String> {
        gather_git_info().map(|info| info.branch)
    }

    fn now_millis(&self) -> u64 {
        self.app_started.elapsed().as_millis() as u64
    }

    fn copy_badge_ui(&self) -> crate::alphacode_tui::tui::CopyBadgeUiState {
        self.copy_badge_ui.clone()
    }

    fn copy_selection_mode(&self) -> bool {
        self.copy_selection_mode
    }

    fn copy_selection_range(&self) -> Option<crate::alphacode_tui::tui::CopySelectionRange> {
        self.normalized_copy_selection()
    }

    fn copy_selection_status(&self) -> Option<crate::alphacode_tui::tui::CopySelectionStatus> {
        if !self.copy_selection_mode {
            return None;
        }

        // Compute selection metrics without building the full selected string,
        // which previously re-allocated the entire selection on every render
        // frame and drag move (O(selection) per frame; a "select all" rebuilt
        // the whole transcript text repeatedly).
        let (selected_chars, selected_lines) = self
            .normalized_copy_selection()
            .and_then(crate::alphacode_tui::tui::ui::copy_selection_metrics)
            .unwrap_or((0, 0));
        let has_selection = selected_chars > 0;
        Some(crate::alphacode_tui::tui::CopySelectionStatus {
            pane: self
                .current_copy_selection_pane()
                .unwrap_or(crate::alphacode_tui::tui::CopySelectionPane::Chat),
            has_action: has_selection,
            selected_chars,
            selected_lines: if has_selection {
                selected_lines.max(1)
            } else {
                0
            },
            dragging: self.copy_selection_dragging,
        })
    }

    fn onboarding_preview_mode(&self) -> bool {
        self.onboarding_preview_mode
    }

    fn onboarding_welcome_active(&self) -> bool {
        App::onboarding_welcome_active(self)
    }

    fn onboarding_welcome_kind(&self) -> crate::alphacode_tui::tui::OnboardingWelcomeKind {
        App::onboarding_welcome_kind(self)
    }

    fn suggestion_prompts(&self) -> Vec<(String, String)> {
        App::suggestion_prompts(self)
    }

    fn cache_ttl_status(&self) -> Option<crate::alphacode_tui::tui::CacheTtlInfo> {
        let last_completed = self.last_api_completed?;
        let provider = self.provider_name();
        let model = self.provider_model();
        let last_provider = self.last_api_completed_provider.as_deref()?;
        let last_model = self.last_api_completed_model.as_deref()?;
        if last_provider != provider || last_model != model {
            return None;
        }
        let ttl_secs =
            crate::alphacode_tui::tui::cache_ttl_for_provider_model(provider, Some(&model))?;
        let elapsed = last_completed.elapsed().as_secs();
        let remaining = ttl_secs.saturating_sub(elapsed);
        Some(crate::alphacode_tui::tui::CacheTtlInfo {
            remaining_secs: remaining,
            ttl_secs,
            is_cold: remaining == 0,
            cold_for_secs: elapsed.saturating_sub(ttl_secs),
            cached_tokens: self.last_turn_input_tokens,
        })
    }
}

#[cfg(test)]
#[path = "tui_state/swarm_panel_key_tests.rs"]
mod swarm_panel_key_tests;

#[cfg(test)]
#[path = "tui_state/inline_swarm_subtree_tests.rs"]
mod inline_swarm_subtree_tests;

#[cfg(test)]
#[path = "tui_state/swarm_spawned_ids_tests.rs"]
mod swarm_spawned_ids_tests;

#[path = "tui_state/context_snapshot.rs"]
mod context_snapshot;
#[path = "tui_state/info_widget_data.rs"]
mod info_widget_data;

#[path = "tui_state/widget_identity.rs"]
mod widget_identity;

#[path = "tui_state/swarm_controls.rs"]
mod swarm_controls;
pub(crate) use swarm_controls::SwarmPanelView;
pub(crate) use swarm_controls::filter_inline_swarm_subtree;
use swarm_controls::swarm_spawned_ids_from_transcript;
