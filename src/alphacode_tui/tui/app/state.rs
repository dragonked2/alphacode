//! State.
use super::*;

pub(super) struct SwarmTranscriptMembersCache {
    pub(super) display_messages_version: u64,
    pub(super) remote_swarm_members_revision: u64,
    pub(super) swarm_enabled: bool,
    pub(super) debug_force_inline_gallery: bool,
    pub(super) is_remote: bool,
    pub(super) session_id: Option<String>,
    pub(super) members: std::sync::Arc<Vec<crate::protocol::SwarmMemberStatus>>,
}

/// State for an in-progress OAuth/API-key login flow triggered by `/login`.
/// TUI Application state
pub struct App {
    pub(super) provider: Arc<dyn Provider>,
    pub(super) registry: Registry,
    pub(super) skills: Arc<SkillRegistry>,
    pub(super) mcp_manager: Arc<RwLock<McpManager>>,
    pub(super) messages: Vec<Message>,
    pub(super) session: Session,
    pub(super) display_messages: Vec<DisplayMessage>,
    pub(super) display_messages_version: u64,
    pub(super) display_user_message_count: usize,
    pub(super) display_edit_tool_message_count: usize,
    pub(super) compacted_history_lazy: CompactedHistoryLazyState,
    /// When older compacted history has just been loaded, this anchors the
    /// viewport to the content the reader was looking at so the prepend does not
    /// visibly jump. Resolved into `scroll_offset` by the next render frame.
    pub(super) pending_history_anchor: Option<HistoryScrollAnchor>,
    pub(super) input: String,
    pub(super) command_candidates_cache: RefCell<Option<CommandCandidatesCache>>,
    /// Per-input memo for `command_suggestions()`; see
    /// [`CommandSuggestionsCache`].
    pub(super) command_suggestions_cache: RefCell<Option<CommandSuggestionsCache>>,
    /// Monotonic frame counter bounding the lifetime of
    /// `command_suggestions_cache` to a single frame.
    pub(super) command_suggestions_epoch: std::cell::Cell<u64>,
    /// Memo for the swarm-spawned-agent scan behind
    /// `TuiState::swarm_members_for_transcript`, keyed by
    /// `display_messages_version`. The scan walks every tool message's full
    /// content, so recomputing it per frame (it participates in the body-cache
    /// key) made long swarm sessions pay an O(transcript) scan at animation
    /// FPS. A version match makes the memo exactly as fresh as a rescan.
    pub(super) swarm_spawned_ids_cache:
        RefCell<Option<(u64, std::sync::Arc<std::collections::HashSet<String>>)>>,
    pub(super) remote_swarm_members_revision: u64,
    pub(super) swarm_transcript_members_cache: RefCell<Option<SwarmTranscriptMembersCache>>,
    /// Recency/frequency memory behind the palette ranking tiebreak; see
    /// [`CommandUsageTracker`].
    pub(super) command_usage: CommandUsageTracker,
    pub(super) cursor_pos: usize,
    /// Anchor of the keyboard text selection in the composer (a byte offset
    /// into `input`), or `None` when nothing is selected.
    ///
    /// The anchor and `cursor_pos` together describe the selected range:
    /// `cursor_pos` is the moving end, the anchor is where the selection
    /// started. An anchor equal to the cursor means "no selection".
    pub(super) input_selection_anchor: Option<usize>,
    /// Vim modal-editing state for the composer, present only while
    /// `display.vim_mode` is on (see input/vim_composer.rs).
    pub(super) vim_composer: Option<crate::alphacode_platform::themes_accessibility::VimState>,
    /// Vim yank/delete register (`yy`/`dd`/`x` -> `p`).
    pub(super) vim_yank: String,
    pub(super) scroll_offset: usize,
    /// Pauses auto-scroll when user scrolls up during streaming
    pub(super) auto_scroll_paused: bool,
    pub(super) active_skill: Option<String>,
    pub(super) is_processing: bool,
    // Live streaming/turn progress (text, per-turn tokens, TPS tracking).
    pub(super) streaming: StreamingProgress,
    /// Keeps the machine awake while a turn is processing/streaming.
    pub(super) power_inhibitor: crate::power_inhibit::PowerInhibitor,
    pub(super) should_quit: bool,
    // Message queueing
    pub(super) queued_messages: Vec<String>,
    pub(super) hidden_queued_system_messages: Vec<String>,
    pub(super) current_turn_system_reminder: Option<String>,
    // Upstream provider (e.g., which provider OpenRouter routed to)
    pub(super) upstream_provider: Option<String>,
    // Active stream connection type (websocket/https/etc.)
    pub(super) connection_type: Option<String>,
    // Provider-supplied human-readable transport detail for the current stream
    pub(super) status_detail: Option<String>,
    // Session-wide token + cache accounting (accumulated across all turns).
    pub(super) token_accounting: TokenAccounting,
    // KV cache baseline tracking + per-turn miss attribution.
    pub(super) kv_cache: KvCacheState,
    // Accumulated session cost + cached per-model pricing.
    pub(super) cost: CostState,
    // Context limit tracking (for compaction warning)
    pub(super) context_limit: u64,
    pub(super) context_warning_shown: bool,
    // Context info (what's loaded in system prompt)
    pub(super) context_info: crate::prompt::ContextInfo,
    // Monotonic revision for prompt/context-affecting state. Info widgets use this to avoid stale
    // cached context after compaction, prompt rebuilds, tool-definition refreshes, or message edits.
    pub(super) context_revision: u64,
    // Track last streaming activity for "stale" detection
    pub(super) last_stream_activity: Option<Instant>,
    // When the user last pressed a key, mouse-scrolled, or pasted.
    //
    // Distinct from `last_stream_activity`, which tracks *provider* output: a
    // user typing into an idle session produces no stream events at all, so that
    // field cannot tell "actively composing" from "sitting untouched". The redraw
    // scheduler needs the difference so it can keep the decorative animation out
    // of the way of keystrokes.
    pub(super) last_user_interaction: Option<Instant>,
    // Provider has emitted MessageEnd, but the turn is still finalizing bookkeeping.
    pub(super) stream_message_ended: bool,
    // A remote Done received while paced text is still buffered. The redraw
    // tick replays it after the backlog drains and one final live frame renders,
    // preventing Done from force-flushing a whole provider burst at once.
    pub(super) deferred_stream_done_id: Option<u64>,
    // Server-reported processing snapshot captured from resume/history before live events arrive.
    pub(super) remote_resume_activity: Option<RemoteResumeActivity>,
    // First tick at which a queued follow-up was observed sitting undispatched
    // while the client was idle. Drives the starvation watchdog that recovers a
    // stranded auto-poke continuation instead of spinning forever.
    pub(super) queued_followup_starved_since: Option<Instant>,
    // Reload reconnect is waiting for server history before deciding whether to continue.
    pub(super) pending_reload_reconnect_status: Option<PendingReloadReconnectStatus>,
    // Current status
    pub(super) status: ProcessingStatus,
    // Subagent status (shown during Task tool execution)
    pub(super) subagent_status: Option<String>,
    // Batch progress (shown during batch tool execution)
    pub(super) batch_progress: Option<crate::bus::BatchProgress>,
    pub(super) batch_progress_revision: u64,
    pub(super) processing_started: Option<Instant>,
    // User-visible turn timer. Preserved across synthetic auto-poke follow-ups so elapsed time
    // reflects the original user turn rather than only the latest poke resend.
    pub(super) visible_turn_started: Option<Instant>,
    // When the last API response completed (for cache TTL tracking)
    pub(super) last_api_completed: Option<Instant>,
    // Provider/model that produced the last completed API response. A warm cache is only
    // meaningful for the same provider and model; switching either should make cache state cold.
    pub(super) last_api_completed_provider: Option<String>,
    pub(super) last_api_completed_model: Option<String>,
    // Input tokens from the last completed turn (for cache TTL display)
    pub(super) last_turn_input_tokens: Option<u64>,
    // Pending turn to process (allows UI to redraw before processing starts)
    pub(super) pending_turn: bool,
    // When armed by /poke, automatically continue prompting until todos are complete.
    pub(super) auto_poke_incomplete_todos: bool,
    /// How many times we've poked for incomplete todos in this cycle without
    /// any todo progress. Stops after MAX_AUTO_POKE_INCOMPLETE_ATTEMPTS
    /// consecutive no-progress pokes to avoid infinite loops when the agent
    /// says "done" without actually completing todos.
    pub(super) auto_poke_incomplete_attempts: u8,
    /// Open-todo ids observed at the most recent poke. A todo that was open
    /// then and is gone now was completed or dropped, which is progress: the
    /// poke budget restarts so an agent that is genuinely working through a
    /// long plan is not abandoned mid-flight. Only an agent that stalls with
    /// the same open set for MAX_AUTO_POKE_INCOMPLETE_ATTEMPTS consecutive
    /// pokes is given up on.
    pub(super) auto_poke_last_incomplete_ids: Vec<String>,
    /// Whether the current auto-poke cycle has already challenged an abrupt
    /// final confidence increase. Low or missing completion confidence keeps
    /// retrying, but a spike gets one dedicated independent-validation turn.
    pub(super) todo_confidence_spike_challenged: bool,
    /// Whether this turn's deferred quality-check digest has already been
    /// delivered. The digest asks the model to verify weak points, so re-asking
    /// after it has done so would loop; one delivery per turn is the contract.
    pub(super) todo_gate_digest_delivered: bool,
    /// How many completion-confidence gate nudges the current auto-poke cycle
    /// has sent. Without a budget, a model that stops updating its todos gets
    /// nudged on every turn forever, silently burning an API call per tick.
    pub(super) todo_completion_gate_attempts: u8,
    /// Set when the current turn ended with a provider guardrail/refusal stop
    /// (ServerEvent::ProviderGuardrail). Consumed by the Done handler to
    /// update `consecutive_guardrail_stops`.
    pub(super) turn_guardrail_stopped: bool,
    /// Consecutive turns that ended in a provider guardrail/refusal stop.
    /// Auto-poke and overnight poke must stop re-sending after a few of
    /// these: the same request refused once is almost always refused again,
    /// so blindly poking loops forever (observed live: one refused API call
    /// every ~7s until manually interrupted).
    pub(super) consecutive_guardrail_stops: u8,
    // When armed by /overnight, automatically continue guarded follow-up turns until wake/wrap.
    pub(super) overnight_auto_poke: Option<OvernightAutoPokeState>,
    // Pending cross-provider resend after a failover warning/countdown.
    pub(super) pending_provider_failover: Option<PendingProviderFailover>,
    // Interactive "switch to next best model/method and resend" offer surfaced
    // after a provider turn error; accepted with a keypress.
    pub(super) pending_fallback_offer: Option<PendingFallbackOffer>,
    // Remote sessions: the failed turn payload staged by an accepted fallback
    // offer, dispatched once the server confirms the route switch.
    pub(super) pending_fallback_resend: Option<FallbackResendPayload>,
    // Interactive "spawn a alphacode agent to merge the diverged update" offer shown
    // after an update fails because the local checkout and upstream diverged.
    // Accepted with the same key as the fallback offer.
    pub(super) pending_merge_offer: Option<PendingMergeOffer>,
    // Local session file write to flush once the first "sending" frame is visible.
    pub(super) session_save_pending: bool,
    // Tool calls detected during streaming (shown in real-time with details)
    pub(super) streaming_tool_calls: Vec<ToolCall>,
    // Assistant transcript messages committed during the current provider
    // attempt (at ToolStart boundaries). A RetryRollback removes exactly this
    // many trailing assistant messages; reset whenever a new API attempt's
    // output starts cleanly or the turn ends.
    pub(super) attempt_committed_assistant_messages: usize,
    // Provider-specific session ID for conversation resume
    pub(super) provider_session_id: Option<String>,
    // One-step undo snapshot captured before the most recent local rewind.
    pub(super) rewind_undo_snapshot: Option<LocalRewindUndoSnapshot>,
    // Cancel flag for interrupting generation
    pub(super) cancel_requested: bool,
    // Set when repeated output is detected during generation. The stream loop
    // consumes this immediately, discards the incomplete attempt, and pauses
    // automatic follow-ups for the turn.
    pub(super) repetition_stop_requested: bool,
    // Remote sessions need an explicit server cancel request after the local
    // stream detector trips. Keep it one-shot while awaiting Done/Interrupted.
    pub(super) repetition_remote_cancel_sent: bool,
    // Quit confirmation: tracks when first Ctrl+C was pressed
    pub(super) quit_pending: Option<Instant>,
    // Debounce redraw storms while the terminal is being resized.
    pub(super) last_resize_redraw: Option<Instant>,
    // A throttled resize still needs one trailing geometry reset and repaint at
    // the final terminal dimensions.
    pub(super) resize_redraw_pending: bool,
    // Cached MCP server names and tool counts (updated on connect/disconnect)
    pub(super) mcp_server_names: Vec<(String, usize)>,
    // MCP servers whose last connection attempt failed (names only; the
    // reason lives in the MCP status store). Kept apart from
    // `mcp_server_names` so a failed server is never rendered as a
    // zero-tool "connecting" one.
    pub(super) mcp_failed_servers: Vec<String>,
    // When the current connection phase (authenticating/connecting/waiting) began.
    // Reset on every phase change so the "suspiciously long" yellow status is
    // measured per-attempt instead of inheriting the whole-turn elapsed time
    // (which would immediately render yellow on later round-trips of a turn).
    pub(super) connection_phase_started: Option<Instant>,
    // Semantic stream buffer for chunked output
    pub(super) stream_buffer: StreamBuffer,
    // Track thinking start time for extended thinking display
    pub(super) thinking_start: Option<Instant>,
    // Whether we've inserted the current turn's thought line
    pub(super) thought_line_inserted: bool,
    // Buffer for accumulating thinking content during a thinking session
    pub(super) thinking_buffer: String,
    // Whether the legacy single-line thought prefix was emitted this session
    pub(super) thinking_prefix_emitted: bool,
    // Whether we are currently streaming reasoning (dim+italic) text
    pub(super) reasoning_streaming: bool,
    // Incomplete trailing reasoning line awaiting a newline. Rendered live as the
    // streaming buffer's tail (dim+italic) so reasoning trickles in token-by-token;
    // promoted to a committed line once its newline arrives.
    pub(super) reasoning_pending_line: String,
    // Byte length of the live partial-reasoning markup currently appended to
    // `streaming_text` (the rendered tail of `reasoning_pending_line`). Truncated
    // and re-appended on each delta so the in-progress line updates in place.
    pub(super) reasoning_partial_len: usize,
    // Byte offset in `streaming_text` where the current reasoning block began
    // (recorded by `open_reasoning_region`). Used in `current` mode to slice the
    // closed reasoning block back out of the stream in place, keeping any answer
    // text that preceded it in order.
    pub(super) reasoning_block_start: Option<usize>,
    // Reasoning traces anchored during the current turn (`current`
    // reasoning-display mode). Each entry tracks the display index plus the
    // transcript's wrapped-line total when it anchored, so stale traces can be
    // garbage-collected once they are provably scrolled off-screen (no visible
    // motion). All remaining traces are removed when the next user prompt is
    // submitted, keeping `current` mode ephemeral across turns without ever
    // moving a trace while it is visible.
    pub(super) turn_reasoning_traces: Vec<TurnReasoningTrace>,
    // Hot-reload: if set, exec into new binary with this session ID (no rebuild)
    pub(super) reload_requested: Option<String>,
    // Hot-rebuild: if set, do full git pull + cargo build + tests then exec
    pub(super) rebuild_requested: Option<String>,
    // Update: if set, check for and download update from GitHub releases then exec
    pub(super) update_requested: Option<String>,
    // Interactive background client maintenance action currently running
    pub(super) background_client_action: Option<crate::bus::ClientMaintenanceAction>,
    // Reload the updated/rebuilt client once the current turn is idle
    pub(super) pending_background_client_reload:
        Option<(String, crate::bus::ClientMaintenanceAction)>,
    // Restart: if set, exec into current binary with this session ID (no build)
    pub(super) restart_requested: Option<String>,
    // Pasted content storage (displayed as placeholders, expanded on submit)
    pub(super) pasted_contents: input::PasteBuffer,
    pub(super) clipboard_paste_draft: Option<(String, String, usize)>,
    pub(super) clipboard_paste_native_echo_expected: bool,
    pub(super) clipboard_paste_echo: Option<input::ClipboardPasteEcho>,
    // Pending pasted images (media_type, base64_data) attached to next message
    pub(super) pending_images: Vec<(String, String)>,
    // One-shot flag: the next submitted prompt is routed to a new headed session.
    pub(super) route_next_prompt_to_new_session: bool,
    // Restore-time flag: auto-submit restored input after startup.
    pub(super) submit_input_on_startup: bool,
    /// Debug guard: tracks the last reason the startup auto-submit was deferred
    /// so `process_remote_followups` logs each distinct blocker exactly once
    /// instead of spamming every tick. Used to debug headed-spawn prompts that
    /// appear "seen but never sent".
    pub(super) startup_submit_deferred_reason: Option<&'static str>,
    /// One-shot/session-local preview of the first-run onboarding empty state.
    pub(super) onboarding_preview_mode: bool,
    /// Active onboarding simulator: `Some(index)` is the current simulated
    /// screen (driven by `onboarding_sim.rs`); `None` when not simulating. The
    /// simulator seeds synthetic phases so a developer can step through every
    /// first-run screen via Alt+5 reset or Cmd+5 toggle without touching real auth state.
    pub(super) onboarding_sim: Option<usize>,
    /// Active guided first-run onboarding flow (model select -> continue ->
    /// transcript pick -> suggestions). `None` when not onboarding.
    pub(super) onboarding_flow: Option<onboarding_flow::OnboardingFlow>,
    /// Shared cancellation guard for delayed post-login model catalog refreshes.
    /// Onboarding completion clears it so a late catalog result cannot override
    /// the model after the user has moved into a normal session.
    pub(super) onboarding_auto_model_selection_active: Arc<AtomicBool>,
    /// One-shot guard: have we evaluated whether to auto-start the onboarding
    /// flow on startup yet? The fresh-install path logs in at the CLI before the
    /// TUI launches, so no in-TUI login event fires; this lets us still begin the
    /// flow once the TUI is ready and already authenticated.
    pub(super) onboarding_startup_checked: bool,
    /// `Some(started_at)` between committing the login-import screen (Enter on
    /// the Yes/No list) and the async import resolving via `LoginCompleted`.
    /// While set, the onboarding welcome card shows an "Importing your
    /// logins..." progress state instead of the manual-login recovery copy, so
    /// the user isn't told to "log in again" right after choosing to import. The
    /// timestamp lets the onboarding tick watchdog recover the flow if the async
    /// `LoginCompleted` event never arrives (e.g. a wedged runtime), so the user
    /// can never be permanently stranded on the progress screen. `None` when no
    /// import is in flight.
    pub(super) onboarding_import_in_progress: Option<Instant>,
    /// Set when a login import attempt failed (or imported nothing), so the
    /// onboarding recovery screen can explain what went wrong and give concrete
    /// next steps instead of the generic first-run "log in to get started" copy.
    /// `None` when there is no failure to report. Cleared when the user leaves
    /// the recovery screen (opens the picker) or onboarding advances.
    pub(super) onboarding_import_error: Option<String>,
    /// The provider id we were importing/validating when onboarding failed, used
    /// to target the agent repair brief (`alphacode auth-test --provider X`). `None`
    /// when unknown.
    pub(super) onboarding_import_failed_provider: Option<String>,
    /// Whether the user explicitly committed a choice on the onboarding
    /// "Telemetry settings" page. When true, the post-login default write is
    /// skipped so it cannot clobber an explicit "send everything" opt-in.
    pub(super) onboarding_telemetry_choice_made: bool,
    /// Pending first-run model-validation request for the new-session screen.
    /// In remote/client mode the live default model is reported by the server
    /// asynchronously, so we record that a validation is wanted and let the
    /// onboarding tick fire it once a concrete model id (not "unknown") is
    /// known. `None` means no validation is pending.
    pub(super) onboarding_pending_model_validation:
        Option<onboarding_flow::OnboardingPendingValidation>,
    /// Prefetched result of the onboarding recent-project lookup. `None` means no
    /// prefetch was started; `Some(slot)` holds `None` while the background scan
    /// runs and `Some(result)` once it finished. Keeps the first-run "find bugs"
    /// action from blocking on a cold session-list disk scan.
    pub(super) onboarding_recent_project_prefetch:
        Option<std::sync::Arc<std::sync::Mutex<Option<Option<std::path::PathBuf>>>>>,
    // Inline UI state for copy badges ([Alt] [⇧] [S])
    pub(super) copy_badge_ui: CopyBadgeUiState,
    // Modal in-app selection/copy state for the chat viewport.
    pub(super) copy_selection_mode: bool,
    pub(super) copy_selection_anchor: Option<crate::alphacode_tui::tui::CopySelectionPoint>,
    pub(super) copy_selection_cursor: Option<crate::alphacode_tui::tui::CopySelectionPoint>,
    pub(super) copy_selection_pending_anchor: Option<crate::alphacode_tui::tui::CopySelectionPoint>,
    pub(super) copy_selection_dragging: bool,
    pub(super) copy_selection_goal_column: Option<usize>,
    /// While drag-selecting with the mouse held at the top/bottom edge of a pane,
    /// keep auto-scrolling on every tick (browser-style) until the drag leaves the
    /// edge or ends. Stores the pane and whether to scroll upward.
    pub(super) copy_selection_edge_autoscroll:
        Option<(crate::alphacode_tui::tui::CopySelectionPane, bool)>,
    // Debug socket broadcast channel (if enabled)
    pub(super) debug_tx: Option<tokio::sync::broadcast::Sender<super::super::backend::DebugEvent>>,
    // Remote provider info (set when running in remote mode)
    pub(super) remote_client_instance_id: String,
    pub(super) remote_provider_name: Option<String>,
    pub(super) remote_provider_model: Option<String>,
    /// Monotonic counter bumped each time the server pushes a fresh remote model
    /// catalog snapshot (`AvailableModelsUpdated`). The onboarding readiness
    /// validation uses this to wait for the post-login catalog refresh to land
    /// before capturing the model label, so it reports the freshly-selected
    /// model (e.g. gpt-5.5 after an OpenAI login) instead of the stale pre-login
    /// default.
    pub(super) remote_model_catalog_generation: u64,
    /// Server-resolved billing credential reported by a remote server: OAuth
    /// (subscription) vs API key (cost-based), or `None` when the active
    /// provider has no OAuth-vs-API-key distinction. Lets the info widget choose
    /// subscription vs cost-based usage display for remote sessions without
    /// re-deriving it from the provider name.
    pub(super) remote_resolved_credential:
        Option<crate::alphacode_provider_core::ResolvedCredential>,
    pub(super) remote_startup_phase: Option<RemoteStartupPhase>,
    pub(super) remote_startup_phase_started: Option<Instant>,
    pub(super) remote_reasoning_effort: Option<String>,
    pub(super) remote_requested_reasoning_effort: Option<(u64, String)>,
    pub(super) remote_effort_response_id: u64,
    pub(super) remote_effort_requests: std::collections::HashSet<u64>,
    pub(super) remote_service_tier: Option<String>,
    pub(super) remote_transport: Option<String>,
    pub(super) remote_compaction_mode: Option<crate::config::CompactionMode>,
    pub(super) remote_available_entries: Vec<String>,
    pub(super) remote_model_options: Vec<crate::provider::ModelRoute>,
    pub(super) pending_remote_model_refresh_snapshot:
        Option<(Vec<String>, Vec<crate::provider::ModelRoute>)>,
    // Remote MCP servers and skills (set from server in remote mode)
    pub(super) remote_mcp_servers: Vec<String>,
    pub(super) remote_skills: Vec<String>,
    // Total session token usage (from server in remote mode)
    pub(super) remote_total_tokens: Option<(u64, u64)>,
    // Detailed persisted token/cache usage totals (from server in remote mode)
    pub(super) remote_token_usage_totals: Option<crate::protocol::TokenUsageTotals>,
    // Whether the remote session is canary/self-dev (from server)
    pub(super) remote_is_canary: Option<bool>,
    // Remote server version (from server)
    pub(super) remote_server_version: Option<String>,
    // Whether the remote server has a newer binary available
    pub(super) remote_server_has_update: Option<bool>,
    // Auto-reload server when stale (set on first connect if server_has_update)
    pub(super) pending_server_reload: bool,
    // Real session id captured from a History event whose payload we deferred
    // because of a server/runtime version mismatch. The deferral returns before
    // `remote_session_id` is assigned, so without stashing the id here the
    // subsequent client reload handoff has no session to resume and would
    // fabricate a bogus `ses_<ts>_<rand>` id, producing
    // "No session found matching ..." on the next launch (issue #328).
    pub(super) pending_reload_session_id: Option<String>,
    // Defense-in-depth circuit breaker for issue #277: count how many times this
    // client has auto-reloaded the server. A healthy reload happens at most once
    // (afterwards the server is up to date), so repeated auto-reloads indicate a
    // false-positive "update available" loop. Past a small threshold we stop
    // auto-reloading and surface a message instead of flickering forever.
    pub(super) server_auto_reload_attempts: u32,
    // Remote server short name (e.g., "running", "blazing")
    pub(super) remote_server_short_name: Option<String>,
    // Remote server icon (e.g., "🔥", "🌫️")
    pub(super) remote_server_icon: Option<String>,
    // Current message request ID (for remote mode - to match Done events)
    pub(super) current_message_id: Option<u64>,
    // Whether running in remote mode
    pub(super) is_remote: bool,
    pub(super) runtime_mode: AppRuntimeMode,
    // Remote rewind/undo request waiting for the server's replacement History payload.
    pub(super) pending_remote_rewind_notice: Option<PendingRemoteRewindNotice>,
    pub(super) pending_session_copy: Option<commands_copy::PendingSessionCopy>,
    pub(super) pending_add: Option<commands_add::PendingAdd>,
    pub(super) clipboard_copy_job: Option<commands_copy::ClipboardCopyJob>,
    // History-recovery watchdog for the "stuck on loading session…" bug. When a
    // remote (re)connect never receives the bootstrap `History` event, every
    // prompt path is gated behind `has_loaded_history()` and the session is
    // permanently stuck on "loading session…" until the user runs `/restart`.
    // These track when the current connection began waiting for history and how
    // many times we have re-requested it, so the watchdog can re-issue
    // `GetHistory` a few times before giving up.
    pub(super) remote_history_wait_started: Option<Instant>,
    pub(super) remote_history_recovery_attempts: u32,
    pub(super) remote_history_recovery_last_attempt: Option<Instant>,
    // Server was just spawned - allow initial connection retries in run_remote
    pub(super) server_spawning: bool,
    // Whether running in replay mode (readonly playback of a saved session)
    pub is_replay: bool,
    // Suppress terminal title updates for off-screen/silent replay instances.
    pub(super) suppress_terminal_title_updates: bool,
    /// Override for elapsed time during headless video replay.
    pub replay_elapsed_override: Option<Duration>,
    /// Sim-time at which processing started (video replay only)
    pub(super) replay_processing_started_ms: Option<f64>,
    // Remember tool call ids that have appeared in the provider transcript
    pub(super) tool_call_ids: HashSet<String>,
    // Remember tool call ids that already have outputs
    pub(super) tool_result_ids: HashSet<String>,
    // Number of provider messages already indexed for missing tool-output repair
    pub(super) tool_output_scan_index: usize,
    // Current session ID (from server in remote mode)
    pub(super) remote_session_id: Option<String>,
    // All sessions on the server (remote mode only)
    pub(super) remote_sessions: Vec<String>,
    pub(super) remote_side_pane_images: Vec<crate::session::RenderedImage>,
    /// Cached image-set signature. Text-only transcript changes must not
    /// invalidate this because rebuilding it materializes every image payload.
    pub(super) side_pane_images_signature_cache: std::cell::Cell<Option<(usize, u64)>>,
    // Swarm member status snapshots (remote mode only)
    pub(super) remote_swarm_members: Vec<crate::protocol::SwarmMemberStatus>,
    // Latest swarm plan snapshot (local or remote server event stream)
    pub(super) swarm_plan_items: Vec<crate::plan::PlanItem>,
    pub(super) swarm_plan_version: Option<u64>,
    pub(super) swarm_plan_swarm_id: Option<String>,
    // Number of connected clients (remote mode only)
    pub(super) remote_client_count: Option<usize>,
    // Build version tracking for auto-migration
    pub(super) known_stable_version: Option<String>,
    // Last time we checked for stable version
    pub(super) last_version_check: Option<Instant>,
    // Pending migration to new stable version
    pub(super) pending_migration: Option<String>,
    // Session to resume on connect (remote mode)
    pub(super) resume_session_id: Option<String>,
    // Exit code to use when quitting (for canary wrapper communication)
    pub(super) requested_exit_code: Option<i32>,
    // Memory feature toggle for this session
    pub(super) memory_enabled: bool,
    // Automatic end-of-turn review toggle for this session
    pub(super) autoreview_enabled: bool,
    // Automatic end-of-turn judge toggle for this session
    pub(super) autojudge_enabled: bool,
    // Last requested `/improve` mode for this session.
    pub(super) improve_mode: Option<ImproveMode>,
    // Suppress duplicate memory injection messages for near-identical prompts.
    pub(super) last_injected_memory_signature: Option<(String, Instant)>,
    // Swarm feature toggle for this session
    pub(super) swarm_enabled: bool,
    // Debug-only: force the inline swarm gallery active (bypasses spawn-mode
    // and members-present gating) so visual tests can drive it deterministically.
    pub(super) debug_force_inline_gallery: bool,
    // Currently selected agent index in the inline swarm panel (display order).
    pub(super) swarm_panel_selected: usize,
    // Whether the inline swarm panel has keyboard focus (navigable list + detail).
    pub(super) swarm_panel_focused: bool,
    // Whether the focused swarm panel owns the main transcript viewport.
    pub(super) swarm_panel_full_page: bool,
    // Diff display mode (toggle with Alt+G)
    pub(super) diff_mode: crate::config::DiffDisplayMode,
    // Center all content (from config)
    pub(crate) centered: bool,
    // Diagram display mode (from config)
    pub(super) diagram_mode: crate::config::DiagramDisplayMode,
    // Whether the pinned diagram pane has focus
    pub(super) diagram_focus: bool,
    // Selected diagram index in pinned mode (most recent = 0)
    pub(super) diagram_index: usize,
    // Diagram scroll offsets in cells (only used when focused)
    pub(super) diagram_scroll_x: i32,
    pub(super) diagram_scroll_y: i32,
    // Diagram pane width ratio (percentage)
    pub(super) diagram_pane_ratio: u8,
    // Animation state for smooth pane ratio transitions
    pub(super) diagram_pane_ratio_from: u8,
    pub(super) diagram_pane_ratio_target: u8,
    pub(super) diagram_pane_anim_start: Option<Instant>,
    // Set once the user manually resizes the pane (drag or +/- keys), so the
    // adaptive image-width default stops overriding their explicit choice.
    pub(super) diagram_pane_ratio_user_adjusted: bool,
    // Whether the pinned diagram pane is visible
    pub(super) diagram_pane_enabled: bool,
    // Position of pinned diagram pane (side or top)
    pub(super) diagram_pane_position: crate::config::DiagramPanePosition,
    // Diagram zoom percentage (100 = normal)
    pub(super) diagram_zoom: u8,
    // Last diagram hash that was actually visible in the pinned pane.
    // Used to detect identity/layout changes that should reset back to fit.
    pub(super) last_visible_diagram_hash: Option<u64>,
    // Whether the user is dragging the diagram pane border
    pub(super) diagram_pane_dragging: bool,
    // Scroll offset for pinned diff pane
    pub(super) diff_pane_scroll: usize,
    pub(super) diff_pane_scroll_x: i32,
    pub(super) side_panel_image_zoom_percent: u8,
    pub(super) diff_pane_focus: bool,
    pub(super) diff_pane_auto_scroll: bool,
    pub(super) side_panel: crate::side_panel::SidePanelSnapshot,
    pub(super) observe_mode_enabled: bool,
    pub(super) observe_page_markdown: String,
    pub(super) observe_page_updated_at_ms: u64,
    pub(super) split_view_enabled: bool,
    pub(super) split_view_markdown: String,
    pub(super) split_view_updated_at_ms: u64,
    pub(super) split_view_rendered_display_version: u64,
    pub(super) split_view_rendered_streaming_version: u64,
    pub(super) todos_view_enabled: bool,
    pub(super) todos_view_markdown: String,
    pub(super) todos_view_updated_at_ms: u64,
    pub(super) todos_view_rendered_hash: u64,
    /// Hash of the todo payload rendered into the inline chat todo card, used
    /// to keep the card live-updating while it stays in the transcript.
    pub(super) todo_card_rendered_hash: u64,
    /// Set when the user explicitly closes the inline todo card, so the next
    /// todo write does not immediately re-open it. Cleared on a new session and
    /// whenever the user asks for the card again.
    pub(super) todo_card_dismissed: bool,
    /// Throttle refreshes of an explicitly opened card.
    pub(super) todo_card_probed_at: Option<Instant>,
    /// A pushed empty list is authoritative too. Never repopulate it from local disk.
    pub(super) remote_todo_snapshot: Option<(String, super::helpers::SessionTodoSnapshot)>,
    pub(super) last_side_panel_refresh: Option<Instant>,
    // Most recently persisted focus target for dictation routing.
    pub(super) last_client_focus_recorded_at: Option<Instant>,
    pub(super) last_client_focus_session_id: Option<String>,
    // Most recently focused side panel page, used to restore visibility when toggled off.
    pub(super) last_side_panel_focus_id: Option<String>,
    // User explicitly hid the side panel with the side-panel toggle key. While set, incoming snapshots may update
    // pages but must not reopen the panel by restoring focused_page_id.
    pub(super) side_panel_user_hidden: bool,
    // True when the user explicitly hid the side panel (e.g. Alt+M) rather than
    // it being auto-hidden. This makes the hide "sticky" so transient image
    // repopulation (such as after a server reload/reconnect) does not re-reveal
    // a panel the user deliberately closed.
    pub(super) side_panel_explicit_hidden: bool,
    // Pin read images to side pane
    pub(super) pin_images: bool,
    // Inline transcript images render expanded (true) or as collapsed label
    // stubs (false). Toggled with Alt+Shift+I; persisted in UI preferences so
    // it survives restarts and session resumes.
    pub(super) inline_images_visible: bool,
    // Per-image inline expand level (Fit/Large), keyed by image id. Cycled
    // by clicking the `expand` badge under an image. Absent ids are `Fit`.
    // `expanded_images_version` bumps on every change so the body/full prep
    // caches (which embed anchored images) invalidate exactly like the
    // `inline_images_visible` toggle does.
    pub(super) expanded_images:
        std::collections::HashMap<u64, super::super::ui::inline_image_ui::ImageExpandLevel>,
    pub(super) expanded_images_version: u64,
    // Auto-hide deadline for the pinned image side pane only.
    pub(super) pinned_images_auto_hide_deadline: Option<Instant>,
    pub(super) pinned_images_seen_count: usize,
    // Show a native terminal scrollbar in the chat viewport.
    pub(super) chat_native_scrollbar: bool,
    // Show a native terminal scrollbar in the side panel.
    pub(super) side_panel_native_scrollbar: bool,
    // Passive inline UI (informational blocks shown above input).
    pub(super) inline_view_state: Option<super::super::InlineViewState>,
    // Interactive model/provider picker
    pub(super) inline_interactive_state: Option<super::super::InlineInteractiveState>,
    // Cached model picker entries. Building these can require hydrating large provider catalogs.
    pub(super) model_picker_cache: Option<ModelPickerCache>,
    pub(super) model_picker_catalog_revision: u64,
    // Short-lived provider boost after login so newly authenticated models surface in /models.
    pub(super) recent_authenticated_provider: Option<(String, Instant)>,
    /// A successful login/import has invalidated the catalog, but the refreshed
    /// provider snapshot has not reached this client yet. While set, `/model`
    /// shows a loading state instead of reusing the pre-login catalog.
    pub(super) auth_catalog_refresh_pending: bool,
    /// A direct OpenAI-compatible API-key paste flow already launched the
    /// profile's own post-login catalog refresh. Consumed by the next
    /// `handle_login_completed` so it does not start a second, racing refresh.
    pub(super) post_login_profile_activation_pending: bool,
    pub(super) pending_model_picker_load: Option<PendingModelPickerLoad>,
    pub(super) model_picker_load_request_id: u64,
    // Pending model switch from picker (for remote mode async processing)
    pub(super) pending_model_switch: Option<String>,
    // Dispatch policy (`/mode`, custom-agent restriction) staged for
    // the daemon in remote mode; drained before the next turn is sent
    // so the daemon enforces it in tool dispatch.
    pub(super) pending_dispatch_policy:
        Option<super::commands_extensibility::PendingDispatchPolicy>,
    pub(super) pending_route_selection: Option<crate::provider::RouteSelection>,
    // Reasoning-effort variant chosen together with a model in the picker
    // (e.g. "gpt-5.5 (high)"), staged for remote mode alongside the model
    // switch. Without forwarding this to the server, it keeps its configured
    // default effort (low by default) and silently runs the newly selected
    // model at the wrong effort (issue #427).
    pub(super) pending_reasoning_effort: Option<String>,
    // Remote SetModel has been sent but ModelChanged has not arrived yet. User
    // prompts submitted in this window are held so the first request cannot race
    // the model switch and use stale provider/model state.
    pub(super) remote_model_switch_in_flight: bool,
    pub(super) pending_prompt_after_model_switch: Option<input::PreparedInput>,
    // A manually submitted prompt that arrived before the remote session's
    // bootstrap History payload was applied. Submitting in that window is racy:
    // the locally-echoed user message is wiped by the `session_changed`
    // `clear_display_messages()` in the History handler (the prompt "vanishes"
    // while the server still streams a reply). Hold it until history loads and
    // let `process_remote_followups` dispatch it, exactly like a staged startup
    // prompt.
    pub(super) pending_prompt_before_history: Option<input::PreparedInput>,
    // Pending account switch from inline picker (for remote mode async processing)
    pub(super) pending_account_picker_action:
        Option<crate::alphacode_tui::tui::AccountPickerAction>,
    // Keybindings for model switching
    pub(super) model_switch_keys: ModelSwitchKeys,
    // Keybindings for effort switching
    pub(super) effort_switch_keys: super::super::keybind::EffortSwitchKeys,
    // Keybindings for scrolling
    pub(super) scroll_keys: ScrollKeys,
    // Keybinding for centered-mode toggle
    pub(super) centered_toggle_keys: CenteredToggleKeys,
    // Configurable pane / mode toggle keybindings
    pub(super) toggle_keys: super::super::keybind::ToggleKeys,
    // Keybindings for Niri-style workspace navigation
    pub(super) workspace_navigation_keys: WorkspaceNavigationKeys,
    // Optional configured keybinding for external dictation
    pub(super) dictation_key: OptionalBinding,
    // Optional configured keybinding for spawning a fresh session in a new terminal
    pub(super) new_terminal_key: OptionalBinding,
    // Optional configured keybinding for opening the /resume session picker
    pub(super) open_resume_key: OptionalBinding,
    // Optional configured keybinding for accepting the post-error fallback offer
    pub(super) fallback_switch_key: OptionalBinding,
    // Config reload generation the keybinding snapshot above was parsed at.
    // Polled on idle ticks so config.toml keybinding edits hot-reload
    // without a restart.
    pub(super) keybindings_config_generation: u64,
    // Active external dictation session, if one is running
    pub(super) dictation_session: Option<dictation::ActiveDictation>,
    // Whether an external dictation command is currently running
    pub(super) dictation_in_flight: bool,
    // Ownership token for the current dictation request.
    pub(super) dictation_request_id: Option<String>,
    // Session that owned the current dictation request when it was started.
    pub(super) dictation_target_session_id: Option<String>,
    // Keep the current chat viewport while typing instead of snapping to bottom.
    pub(super) typing_scroll_lock: bool,
    // Scroll bookmark: stashed scroll position for quick teleport back
    pub(super) scroll_bookmark: Option<usize>,
    // Stashed input: saved via Ctrl+S for later retrieval
    pub(super) stashed_input: Option<(String, usize, input::PasteBuffer)>,
    // Undo history for in-progress input editing (Ctrl+Z)
    //
    // Oldest-first ring: `Vec` with `remove(0)` shifted all remaining entries
    // on every keystroke once the stack was full, which is exactly the case
    // that happens constantly during sustained typing. `VecDeque::pop_front`
    // is O(1) and leaves the remaining snapshots where they are.
    pub(super) input_undo_stack: std::collections::VecDeque<(String, usize, input::PasteBuffer)>,
    // Running total of `input_undo_stack` text capacity, kept incrementally so
    // eviction does not need a full re-summation on every keystroke and so
    // `debug_profile` can report it in O(1).
    pub(super) input_undo_stack_bytes: usize,
    // Short-lived notice for status feedback (model switch, cycle diff mode, etc.)
    pub(super) status_notice: Option<(String, Instant)>,
    // Distinct learned-keybinding nudge ("you keep doing X the slow way, press
    // <key>"). Rendered in its own pop-out color, separate from status_notice,
    // and shown at most once per session.
    pub(super) learn_hint: Option<(String, Instant)>,
    // Whether a learned-keybinding nudge has already been surfaced this session.
    pub(super) learn_hint_shown_this_session: bool,
    pub(super) terminal_setup_hint_shown_this_session: bool,
    // Whether the swarm-config-is-a-prompt hint has been surfaced this session.
    pub(super) swarm_hint_shown_this_session: bool,
    pub(super) subscribe_nudge: subscribe_nudge::SubscribeNudgeState,
    // Inline hotkey feedback: "pressed X → does Y" for rare known chords or
    // "X isn't bound · nearest: ..." for unknown; same slot as learn_hint.
    pub(super) hotkey_feedback: Option<(String, Instant)>,
    // Lazily-loaded persisted per-action hotkey usage counters.
    pub(super) hotkey_usage: Option<hotkey_feedback::HotkeyUsageState>,
    // Per-chord counts of unknown-hotkey notices shown this session.
    pub(super) unknown_hotkey_seen: std::collections::HashMap<String, u32>,
    // When the last unknown-hotkey notice was shown, for rate limiting.
    pub(super) last_unknown_hotkey_notice: Option<Instant>,
    // Persistent startup notice card (e.g. launch-hotkeys / welcome tip) shown on
    // the idle screen of a fresh session. Stashed so it can be re-applied after
    // the remote History bootstrap clears the transcript for a brand-new session,
    // which otherwise makes the card flash for a moment and disappear.
    pub(super) pending_startup_notice: Option<(String, String)>,
    // Experimental feature warnings already shown in this session.
    pub(super) experimental_feature_warnings_seen: HashSet<String>,
    // Active first-use experimental warning for the currently running tool.
    pub(super) active_experimental_feature_notice: Option<String>,
    // Message to interleave during processing (set via Ctrl+Enter in queue mode)
    pub(super) interleave_message: Option<String>,
    // Image attachments associated with the staged interleave message.
    pub(super) interleave_images: Vec<(String, String)>,
    // Message sent as soft interrupt but not yet injected (shown in queue preview until injected)
    pub(super) pending_soft_interrupts: Vec<String>,
    // Soft interrupts written to the socket but not yet acknowledged by the server.
    pub(super) pending_soft_interrupt_requests: Vec<(u64, String)>,
    // Whether the current remote turn should trigger autoreview after completion.
    pub(super) autoreview_after_current_turn: bool,
    // Whether the current remote turn should trigger autojudge after completion.
    pub(super) autojudge_after_current_turn: bool,
    // Startup message to preload into the next spawned split window.
    pub(super) pending_split_startup_message: Option<String>,
    // Parent/original session that feedback flows should report back to after a split launch.
    pub(super) pending_split_parent_session_id: Option<String>,
    // Startup user prompt to auto-submit in the next spawned split window.
    pub(super) pending_split_prompt: Option<PendingSplitPrompt>,
    // Optional model override to apply before opening the next spawned split window.
    pub(super) pending_split_model_override: Option<String>,
    // Optional provider key override to persist into the next spawned split window.
    pub(super) pending_split_provider_key_override: Option<String>,
    // Human-friendly label for the next spawned split window flow.
    pub(super) pending_split_label: Option<String>,
    // Timestamp for showing a temporary client-side running state while a split launch is in flight.
    pub(super) pending_split_started_at: Option<Instant>,
    // Ask the remote followup loop to issue a split request once idle.
    pub(super) pending_split_request: bool,
    // Ask the followup loop to issue a transfer request once idle.
    pub(super) pending_transfer_request: bool,
    // Local transfer preparation currently running in the background.
    pub(super) pending_local_transfer: Option<PendingLocalTransfer>,
    // Automatically reload the remote server when a newer server binary is detected.
    pub(super) auto_server_reload: bool,
    // After an interrupt, wait one redraw before auto-dispatching queued followups so
    // the queued preview can render in the interrupted state first.
    pub(super) pending_queued_dispatch: bool,
    // Reload recovery may restore unsent prompts into the queue. Hold them
    // until the user explicitly submits so reconnect cannot auto-dispatch a
    // half-typed or client-only continuation.
    pub(super) recovered_queue_held_for_user_submit: bool,
    // Tab completion state: (base_input, suggestion_index)
    // base_input is the original input before cycling, suggestion_index is current position
    pub(super) tab_completion_state: Option<(String, usize)>,
    // Selected row in the visible command suggestion list.
    pub(super) command_suggestion_selected: usize,
    /// Composer token whose suggestions the user dismissed.
    ///
    /// `Esc` on an open palette closes the popup and leaves the draft alone;
    /// a second `Esc` clears the draft as usual. The dismissal is scoped to
    /// the token that was open, so editing to a different token reopens the
    /// palette immediately.
    pub(super) dismissed_suggestion: Option<DismissedComposerSuggestion>,
    /// The `@`-mention the current suggestion list was built from.
    ///
    /// Accepting a path replaces *that* token. Re-deriving the token from the
    /// caret at acceptance time would replace the whole draft whenever the
    /// caret had moved out of the mention in the meantime.
    pub(super) command_suggestions_mention:
        RefCell<Option<crate::alphacode_tui::tui::app::path_suggest::MentionToken>>,
    // Time when app started (for startup animations)
    pub(super) app_started: Instant,
    // Whether the client terminal currently has focus. When the terminal window
    // or tab is backgrounded (FocusLost), decorative animations and periodic
    // idle redraws are paused so a swarm of background sessions does not burn
    // CPU animating screens nobody is looking at. Defaults to true because not
    // every terminal reports focus events.
    pub(super) client_focused: bool,
    // Optional client runtime memory logger for low-overhead attribution journaling.
    pub(super) runtime_memory_log: Option<RuntimeMemoryLogController>,
    // Once-per-idle-period retained-heap trim state (see idle_heap_release.rs).
    pub(super) idle_heap_release: idle_heap_release::IdleHeapRelease,
    // Binary modification time when client started (for smart reload detection)
    pub(super) client_binary_mtime: Option<std::time::SystemTime>,
    // Rate limit state: when rate limit resets (if rate limited)
    pub(super) rate_limit_reset: Option<Instant>,
    // Message being sent when rate limit hit (to auto-retry in remote mode)
    pub(super) rate_limit_pending_message: Option<PendingRemoteMessage>,
    // Consecutive turn errors that classify as credential/auth failures.
    // Reset on turn success or auth change; drives the credential-failure
    // circuit breaker that halts automatic resends (see
    // CREDENTIAL_FAILURE_BREAKER_THRESHOLD).
    pub(super) consecutive_credential_failures: u32,
    // Last turn-level stream error (used by /fix to choose recovery actions)
    pub(super) last_stream_error: Option<String>,
    // Raw text of the most recent user prompt that started a turn. Restored to the
    // input box if the turn fails (e.g. "token refresh needed") so the user does not
    // lose what they typed and can resend after recovering.
    pub(super) last_submitted_input: Option<String>,
    pub(super) last_submitted_pastes: input::PasteBuffer,
    // Armed when a local turn fails terminally (v1.1.36 P-2): one keypress
    // resumes the failed turn in place from its preserved session state.
    // Cleared on resume, on a fresh submission, and on turn success.
    pub(super) failed_turn_resume: Option<FailedTurnResume>,
    // Store reload info to pass to agent after reconnection (remote mode)
    pub(super) reload_info: Vec<String>,
    // Debug trace for scripted testing
    pub(super) debug_trace: DebugTrace,
    // Incremental markdown renderer for streaming text (uses RefCell for interior mutability)
    pub(super) streaming_md_renderer: RefCell<IncrementalMarkdownRenderer>,
    /// Ambient mode system prompt override (when running as visible ambient cycle)
    pub(super) ambient_system_prompt: Option<String>,
    /// Pending login flow: if set, next input is intercepted as OAuth code or API key
    pub(super) pending_login: Option<PendingLogin>,
    /// Pending account picker follow-up input (new label or setting value)
    pub(super) pending_account_input: Option<auth::PendingAccountInput>,
    /// Pending SSH remote target prompt. Stores the friendly remote name.
    pub(super) pending_ssh_remote_name: Option<String>,
    /// One-shot flag: force the next paint to clear the terminal first.
    /// Needed after native terminal scrolls mutate the screen outside ratatui's diff model.
    pub(super) force_full_redraw: bool,
    /// One-shot flag: force the next paint to re-emit every cell by invalidating
    /// ratatui's previous buffer, without an intermediate ED2 clear escape.
    /// Chat scrolling uses this to clear wide-grapheme ghosts (ratatui #2357)
    /// without the clear-then-repaint flicker around kitty image placeholders
    /// (issue #404).
    pub(super) force_full_repaint: bool,
    /// Last mouse scroll event timestamp (for trackpad velocity detection)
    pub(super) last_mouse_scroll: Option<Instant>,
    /// Active smooth-scroll target for queued mouse-wheel motion.
    pub(super) mouse_scroll_target: Option<MouseScrollTarget>,
    /// Remaining queued mouse-wheel lines. Positive = down, negative = up.
    pub(super) mouse_scroll_queue: i16,
    /// When the user overscrolls past the bottom of the transcript, an extra
    /// status line is revealed below the input. This records the last time an
    /// overscroll tick was received; the line dwells for a fixed window after
    /// the last tick, then rebounds away. `None` means the line is hidden.
    pub(super) chat_overscroll_last: Option<Instant>,
    /// Timestamp of the most recent downward chat scroll intent. Segments
    /// wheel/key motion into "gestures": a pause longer than
    /// `OVERSCROLL_GESTURE_GAP` starts a new gesture.
    pub(super) chat_scroll_down_last: Option<Instant>,
    /// Whether the current downward scroll gesture began while the transcript
    /// was already pinned to the bottom. Only such gestures reveal the elastic
    /// overscroll line, so momentum from a scroll that merely carries the view
    /// into the bottom does not trigger it.
    pub(super) chat_scroll_gesture_from_bottom: bool,
    /// Grab offset (rows between the pointer and the top of the scrollbar
    /// thumb) while the user drags the native chat scrollbar. `None` when no
    /// drag is in progress; it keeps the thumb glued under the pointer instead
    /// of snapping its center to the press point.
    pub(super) scrollbar_drag_rows: Option<u16>,

    /// When to show the overscroll status line: off, always on, or the elastic
    /// overscroll reveal. From `display.overscroll_status` config.
    pub(super) overscroll_status_mode: crate::config::OverscrollStatusMode,
    /// Scroll offset for changelog overlay (None = not visible)
    pub(super) changelog_scroll: Option<usize>,
    pub(super) help_scroll: Option<usize>,
    pub(super) help_query: String,
    pub(super) help_query_cursor: usize,
    pub(super) help_search_editing: bool,
    pub(super) model_status_scroll: Option<usize>,
    pub(super) model_status_content: String,
    /// Interactive settings overlay (`/config ui`). None = not visible.
    pub(super) config_overlay: Option<super::super::config_overlay::ConfigOverlayState>,
    /// Session picker overlay (None = not visible)
    pub(super) session_picker_overlay: Option<RefCell<super::super::session_picker::SessionPicker>>,
    pub(super) session_picker_mode: SessionPickerMode,
    pub(super) pending_session_picker_load: Option<PendingSessionPickerLoad>,
    pub(super) catchup_return_stack: Vec<String>,
    pub(super) pending_catchup_resume: Option<PendingCatchupResume>,
    pub(super) in_flight_catchup_resume: Option<PendingCatchupResume>,
    /// Login picker overlay (None = not visible)
    pub(super) login_picker_overlay: Option<RefCell<super::super::login_picker::LoginPicker>>,
    /// Account picker overlay (None = not visible)
    pub(super) account_picker_overlay: Option<RefCell<super::super::account_picker::AccountPicker>>,
    /// Usage overlay (None = not visible)
    pub(super) usage_overlay: Option<RefCell<super::super::usage_overlay::UsageOverlay>>,
    /// Whether a usage refresh request is currently in flight.
    pub(super) usage_report_refreshing: bool,
    /// Whether a `/productivity` report generation is currently in flight.
    pub(super) productivity_refreshing: bool,
    /// Last time the passive overnight progress card polled its run files.
    pub(super) last_overnight_card_refresh: Option<Instant>,
    /// Per-client Niri-style workspace navigation state. Previously a process
    /// global; now owned per App instance.
    pub(super) workspace_client: super::super::workspace_client::WorkspaceClientState,
    /// Reverse prompt-history search overlay state (Ctrl+R). None = closed.
    pub(super) prompt_history_search: Option<prompt_history::PromptHistorySearchState>,
    /// Find-in-page over the rendered transcript (Ctrl+F). None = closed.
    pub(super) transcript_search: Option<super::super::transcript_search::TranscriptSearchState>,
    /// Lazily-loaded persisted cross-session prompt history (oldest first,
    /// deduped). None until first use; see `prompt_history.rs`.
    pub(super) persisted_prompt_history: Option<Vec<String>>,
    /// Transcript positions used by the composer's history completion.
    pub(super) prompt_completion_index: RefCell<Option<prompt_history::PromptCompletionIndex>>,
    /// Per-session composer draft persistence sync state; see `draft_store.rs`.
    pub(super) draft_sync: draft_store::DraftSyncState,
}
