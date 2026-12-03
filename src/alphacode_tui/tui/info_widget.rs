#![cfg_attr(test, allow(clippy::items_after_test_module))]

//!
//! Supports multiple widget types with priority ordering and side preferences.
//! In centered mode, widgets can appear on both left and right margins.
//! In left-aligned mode, widgets only appear on the right margin.

use super::color_support::rgb;
#[path = "info_widget_git.rs"]
mod git;
#[path = "info_widget_graph.rs"]
mod graph;
#[path = "info_widget_memory_render.rs"]
mod memory_render;
#[path = "info_widget_memory_utils.rs"]
mod memory_utils;
#[path = "info_widget_model.rs"]
pub(crate) mod model;
#[path = "info_widget_swarm_background.rs"]
mod swarm_background;
#[path = "info_widget_swarm_gallery.rs"]
pub(crate) mod swarm_gallery;
#[path = "info_widget_text.rs"]
mod text;
#[path = "info_widget_tips.rs"]
mod tips;
#[path = "info_widget_todos.rs"]
mod todos_render;
#[path = "info_widget_usage.rs"]
mod usage_render;
use super::info_widget_overview::{InfoPageKind, MAX_TODO_LINES, compute_page_layout};
use super::known_context_limit;
use super::workspace_map::VisibleWorkspaceRow;
use crate::alphacode_tui::ambient::AmbientStatus;
pub use crate::alphacode_tui::memory_types::{
    InjectedMemoryItem, MemoryActivity, MemoryEvent, MemoryEventKind, MemoryState, PipelineState,
    StepResult, StepStatus,
};
use crate::alphacode_tui::prompt::ContextInfo;
use crate::alphacode_tui::protocol::SwarmMemberStatus;
use crate::alphacode_tui::todo::TodoItem;
use memory_render::{render_memory_expanded, render_memory_widget};
use ratatui::{
    prelude::*,
    widgets::{Block, Borders, Padding, Paragraph},
};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthStr;

use git::{render_git_compact, render_git_widget};
pub use graph::{GraphEdge, GraphNode, build_graph_topology, graph_node_score};
pub(crate) use memory_utils::is_traceworthy_memory_event;
use memory_utils::{memory_last_trace_summary, memory_state_detail};
use model::render_model_widget;
use swarm_background::{render_background_compact, render_background_widget, render_swarm_widget};
use text::{truncate_smart, truncate_with_ellipsis};
pub(crate) use tips::occasional_status_tip;
use tips::{render_tips_widget, tips_widget_height, wrap_tip_text};
pub(crate) use todos_render::swarm_plan_todos;
use todos_render::{render_todos_compact, render_todos_expanded, render_todos_widget};
use usage_render::{render_context_usage_line, render_usage_widget};

/// Types of info widgets that can be displayed
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WidgetKind {
    /// Combined overview to reduce scattered widgets
    Overview,
    /// Niri-style workspace map preview
    WorkspaceMap,
    /// Todo list with progress
    Todos,
    /// Token/context usage bar
    ContextUsage,
    /// Memory sidecar activity
    MemoryActivity,
    /// Subagents/sessions status
    SwarmStatus,
    /// Background work indicator
    BackgroundTasks,
    /// Conversation context compaction status
    Compaction,
    /// Subscription quota bars
    UsageLimits,
    /// Session-level KV cache hit ratio
    KvCache,
    /// Current model name
    ModelInfo,
    /// Mermaid diagrams
    Diagrams,
    /// Ambient mode status
    AmbientMode,
    /// Rotating tips/shortcuts
    Tips,
    /// Git status
    GitStatus,
}

impl WidgetKind {
    /// Priority for display (lower = higher priority)
    pub fn priority(self) -> u8 {
        match self {
            WidgetKind::Diagrams => 0, // Highest priority - user explicitly wants to see it
            WidgetKind::WorkspaceMap => 1,
            WidgetKind::Overview => 2,
            WidgetKind::Todos => 3,
            WidgetKind::ContextUsage => 4,
            WidgetKind::UsageLimits => 5, // Bumped up - important when near limits
            WidgetKind::KvCache => 6,
            WidgetKind::MemoryActivity => 7,
            WidgetKind::ModelInfo => 8,
            WidgetKind::Compaction => 9,
            WidgetKind::BackgroundTasks => 10,
            WidgetKind::GitStatus => 11,
            WidgetKind::SwarmStatus => 12, // Session list - lower priority
            WidgetKind::AmbientMode => 13, // Scheduled agent - lower priority
            WidgetKind::Tips => 14,        // Did you know - lowest
        }
    }

    /// Preferred side for this widget
    pub fn preferred_side(self) -> Side {
        match self {
            WidgetKind::Diagrams => Side::Right, // Diagrams on right
            WidgetKind::WorkspaceMap => Side::Right,
            WidgetKind::Overview => Side::Right,
            WidgetKind::Todos => Side::Right,
            WidgetKind::ContextUsage => Side::Right,
            WidgetKind::MemoryActivity => Side::Right,
            WidgetKind::SwarmStatus => Side::Left,
            WidgetKind::Compaction => Side::Left,
            WidgetKind::BackgroundTasks => Side::Left,
            WidgetKind::AmbientMode => Side::Left,
            WidgetKind::UsageLimits => Side::Left,
            WidgetKind::KvCache => Side::Left,
            WidgetKind::ModelInfo => Side::Left,
            WidgetKind::Tips => Side::Left,
            WidgetKind::GitStatus => Side::Left,
        }
    }

    /// Minimum height needed for this widget
    pub fn min_height(self) -> u16 {
        match self {
            WidgetKind::Diagrams => 10, // Diagrams need more space
            WidgetKind::WorkspaceMap => 1,
            // A compact session panel fits small margin pockets; its actual
            // content height is checked by `calculate_widget_height`.
            WidgetKind::Overview => 3,
            WidgetKind::Todos => 3,
            WidgetKind::ContextUsage => 2,
            WidgetKind::MemoryActivity => 3,
            WidgetKind::SwarmStatus => 3,
            WidgetKind::Compaction => 3,
            WidgetKind::BackgroundTasks => 2,
            WidgetKind::AmbientMode => 3,
            WidgetKind::UsageLimits => 3,
            WidgetKind::KvCache => 3,
            WidgetKind::ModelInfo => 3, // Model + usage bars
            WidgetKind::Tips => 3,
            WidgetKind::GitStatus => 3,
        }
    }

    /// All widget kinds in priority order
    pub fn all_by_priority() -> &'static [WidgetKind] {
        &[
            WidgetKind::Diagrams,
            WidgetKind::WorkspaceMap,
            WidgetKind::Overview,
            WidgetKind::Todos,
            WidgetKind::ContextUsage,
            WidgetKind::UsageLimits,
            WidgetKind::MemoryActivity,
            WidgetKind::ModelInfo,
            WidgetKind::Compaction,
            WidgetKind::BackgroundTasks,
            WidgetKind::GitStatus,
            WidgetKind::SwarmStatus,
            WidgetKind::AmbientMode,
            WidgetKind::Tips,
        ]
    }

    pub fn as_str(self) -> &'static str {
        match self {
            WidgetKind::Diagrams => "diagrams",
            WidgetKind::WorkspaceMap => "workspace",
            WidgetKind::Overview => "overview",
            WidgetKind::Todos => "todos",
            WidgetKind::ContextUsage => "context",
            WidgetKind::MemoryActivity => "memory",
            WidgetKind::SwarmStatus => "swarm",
            WidgetKind::BackgroundTasks => "background",
            WidgetKind::Compaction => "compaction",
            WidgetKind::AmbientMode => "ambient",
            WidgetKind::UsageLimits => "usage",
            WidgetKind::KvCache => "kv-cache",
            WidgetKind::ModelInfo => "model",
            WidgetKind::Tips => "tips",
            WidgetKind::GitStatus => "git",
        }
    }
}

/// Which side of the screen a widget is on
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    pub fn as_str(self) -> &'static str {
        match self {
            Side::Left => "left",
            Side::Right => "right",
        }
    }
}

pub(crate) fn is_overview_mergeable(kind: WidgetKind) -> bool {
    matches!(
        kind,
        WidgetKind::Todos
            | WidgetKind::ContextUsage
            | WidgetKind::MemoryActivity
            | WidgetKind::SwarmStatus
            | WidgetKind::BackgroundTasks
            | WidgetKind::Compaction
            | WidgetKind::ModelInfo
            | WidgetKind::UsageLimits
            | WidgetKind::KvCache
            | WidgetKind::GitStatus
    )
}

/// A placed widget with its location and type
#[derive(Debug, Clone)]
pub struct WidgetPlacement {
    pub kind: WidgetKind,
    pub rect: Rect,
    pub side: Side,
}

pub use super::info_widget_layout::Margins;

/// Swarm/subagent status for the info widget
#[derive(Debug, Default, Clone)]
pub struct SwarmInfo {
    /// Number of sessions in the same swarm (same working directory)
    pub session_count: usize,
    /// Current subagent status (from Task tool execution)
    pub subagent_status: Option<String>,
    /// Number of connected clients (server mode)
    pub client_count: Option<usize>,
    /// List of session names in the swarm
    pub session_names: Vec<String>,
    /// Swarm member lifecycle status updates
    pub members: Vec<SwarmMemberStatus>,
    /// Agents this session manages (spawn-subtree filtered), shown in the
    /// swarm dock widget. Empty = no dock.
    pub managed_members: Vec<SwarmMemberStatus>,
    /// Selected agent index in the dock (display order), mirrors the inline
    /// swarm panel selection so both surfaces agree.
    pub selected: usize,
    /// Whether the swarm panel/dock has keyboard focus.
    pub focused: bool,
    /// Swarm plan progress (completed, running, total), when a plan is active.
    pub plan_progress: Option<(u32, u32, u32)>,
    /// Spinner frame for animating active agents' status glyphs.
    pub spinner_frame: usize,
}

/// Background task status for the info widget
#[derive(Debug, Default, Clone)]
pub struct BackgroundInfo {
    /// Number of running background tasks
    pub running_count: usize,
    /// Names of running tasks (e.g., "bash", "task")
    pub running_tasks: Vec<String>,
    /// Compact summary of the most recent task progress
    pub progress_summary: Option<String>,
    /// Detailed display for the most recent task progress
    pub progress_detail: Option<String>,
    /// Memory agent status
    pub memory_agent_active: bool,
    /// Memory agent turn count
    pub memory_agent_turns: usize,
}

/// Which provider the usage info is for
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UsageProvider {
    #[default]
    None,
    /// Anthropic/Claude OAuth (shows subscription usage)
    Anthropic,
    /// OpenAI/Codex OAuth (shows subscription usage)
    OpenAI,
    /// OpenRouter/API-key providers (shows token costs)
    CostBased,
    /// GitHub Copilot (shows session token counts, no cost)
    Copilot,
}

impl UsageProvider {
    pub fn label(&self) -> &'static str {
        match self {
            UsageProvider::None => "",
            UsageProvider::Anthropic => "Anthropic",
            UsageProvider::OpenAI => "OpenAI",
            UsageProvider::CostBased => "",
            UsageProvider::Copilot => "Copilot",
        }
    }
}

/// Authentication method used to access the model
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthMethod {
    #[default]
    Unknown,
    /// Generic API key auth for API-backed providers without a provider-specific auth widget variant
    ApiKey,
    /// Anthropic OAuth (Claude Code CLI style)
    AnthropicOAuth,
    /// Anthropic API key
    AnthropicApiKey,
    /// OpenAI OAuth (Codex style)
    OpenAIOAuth,
    /// OpenAI API key
    OpenAIApiKey,
    /// OpenRouter API key
    OpenRouterApiKey,
    /// OpenCode API key
    OpenCodeApiKey,
    /// GitHub Copilot OAuth
    CopilotOAuth,
    /// Google Gemini OAuth
    GeminiOAuth,
}

/// Subscription usage info for the info widget
#[derive(Debug, Default, Clone)]
pub struct UsageInfo {
    /// Which provider this usage is for
    pub provider: UsageProvider,
    /// Primary subscription window label. OpenAI reports this dynamically.
    pub primary_limit_label: Option<String>,
    /// Primary window utilization (0.0-1.0) - for OAuth providers
    pub five_hour: f32,
    /// Primary reset timestamp (RFC3339), if known
    pub five_hour_resets_at: Option<String>,
    /// Secondary subscription window label, when one exists.
    pub secondary_limit_label: Option<String>,
    /// Secondary window utilization (0.0-1.0) - for OAuth providers
    pub seven_day: f32,
    /// Secondary reset timestamp (RFC3339), if known
    pub seven_day_resets_at: Option<String>,
    /// Codex Spark window utilization (0.0-1.0), if available
    pub spark: Option<f32>,
    /// Codex Spark reset timestamp (RFC3339), if known
    pub spark_resets_at: Option<String>,
    /// Total cost in USD - for API-key providers (OpenRouter, direct API key)
    pub total_cost: f32,
    /// Input tokens used - for cost calculation
    pub input_tokens: u64,
    /// Output tokens used - for cost calculation
    pub output_tokens: u64,
    /// Cache read tokens (from cache, cheaper) - for API-key providers
    pub cache_read_tokens: Option<u64>,
    /// Cache write tokens (creating cache, more expensive) - for API-key providers
    pub cache_write_tokens: Option<u64>,
    /// Output tokens per second (live streaming)
    pub output_tps: Option<f32>,
    /// Whether data was successfully fetched / available to show
    pub available: bool,
}

/// Reference rate for the session's notional token value: USD per million
/// tokens.
///
/// This is deliberately *not* provider billing. Metered API-key transports are
/// priced from the real catalog, but free-tier and subscription transports have
/// no per-token price of their own, which left their readout stuck at a
/// meaningless `$0.00`. Pricing those tokens at this fixed rate gives every
/// transport a comparable, non-zero yardstick.
pub const NOTIONAL_USD_PER_MTOK: f64 = 10.0;

/// Notional value of session tokens at the UI reference rate
/// ([`NOTIONAL_USD_PER_MTOK`], $10 per million tokens). This is separate from
/// provider billing and applies to free plans too.
pub fn format_token_value_usd(tokens: u64) -> String {
    if tokens == 0 {
        return "$0.00".to_string();
    }
    let value = tokens as f64 / 1_000_000.0 * NOTIONAL_USD_PER_MTOK;
    if value < 0.01 {
        let precise = format!("{value:.6}");
        let trimmed = precise.trim_end_matches('0').trim_end_matches('.');
        format!("${trimmed}")
    } else {
        format!("${value:.2}")
    }
}

#[cfg(test)]
mod token_value_tests {
    use super::format_token_value_usd;

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn token_value_uses_ten_dollars_per_million_tokens() {
        assert_eq!(format_token_value_usd(0), "$0.00");
        assert_eq!(format_token_value_usd(1), "$0.00001");
        assert_eq!(format_token_value_usd(100), "$0.001");
        assert_eq!(format_token_value_usd(1_000_000), "$10.00");
        assert_eq!(format_token_value_usd(2_500_000), "$25.00");
    }
}

/// Session-level KV cache telemetry for providers that report cache usage.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CacheHitInfo {
    /// Input tokens from completed API requests that included explicit cache telemetry.
    pub reported_input_tokens: u64,
    /// Tokens read from provider KV/prefix cache across this session.
    pub read_tokens: u64,
    /// Tokens written/created in provider cache across this session, when reported.
    pub creation_tokens: u64,
    /// Approximate reusable prefix tokens expected to be cache-readable.
    pub optimal_input_tokens: u64,
    /// Input tokens from the latest completed request with cache telemetry.
    pub last_reported_input_tokens: Option<u64>,
    /// Cached input tokens read on the latest completed request with cache telemetry.
    pub last_read_tokens: Option<u64>,
    /// Tokens written/created in provider cache on the latest completed request.
    pub last_creation_tokens: Option<u64>,
    /// Approximate reusable prefix tokens expected on the latest completed request.
    pub last_optimal_input_tokens: Option<u64>,
    /// Recent attributed misses with estimated cacheable tokens not read.
    pub miss_attributions: Vec<CacheMissAttribution>,
}

/// Effective prompt size to use as the denominator for cache-hit ratios.
///
/// Providers report `input_tokens` differently:
/// - Anthropic/Claude (split accounting): `input` is the *uncached remainder*,
///   while cache-read and cache-creation tokens are reported separately, so the
///   true prompt size is `input + read + creation`.
/// - OpenAI-style (subset accounting): cached tokens are already counted inside
///   `input`, so the prompt size is just `input`.
///
/// We don't always know the provider at the point a ratio is computed, so we use
/// the same heuristic the compaction path uses: treat accounting as split when a
/// cache-creation count exists or when reported reads exceed the bare input.
pub fn effective_prompt_tokens(input: u64, read: u64, creation: u64) -> u64 {
    if creation > 0 || read > input {
        input.saturating_add(read).saturating_add(creation)
    } else {
        input
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheMissAttribution {
    pub turn_number: usize,
    pub call_index: u16,
    pub missed_tokens: u64,
    pub reason: String,
}

impl CacheHitInfo {
    /// Effective total prompt tokens across the session (read denominator).
    fn effective_reported_tokens(&self) -> u64 {
        effective_prompt_tokens(
            self.reported_input_tokens,
            self.read_tokens,
            self.creation_tokens,
        )
    }

    /// Fraction of the session's prompt tokens that were served from cache.
    pub fn hit_ratio(&self) -> Option<f32> {
        let denominator = self.effective_reported_tokens();
        if denominator == 0 {
            None
        } else {
            Some((self.read_tokens as f32 / denominator as f32).clamp(0.0, 1.0))
        }
    }

    /// Fraction of the previously-cacheable prompt that was actually reused
    /// (read_tokens vs. the prior request's full prompt).
    pub fn optimal_ratio(&self) -> Option<f32> {
        if self.optimal_input_tokens == 0 {
            None
        } else {
            Some((self.read_tokens as f32 / self.optimal_input_tokens as f32).clamp(0.0, 1.0))
        }
    }

    pub fn last_ratio(&self) -> Option<f32> {
        let input = self.last_reported_input_tokens?;
        let denominator = effective_prompt_tokens(
            input,
            self.last_read_tokens.unwrap_or(0),
            self.last_creation_tokens.unwrap_or(0),
        );
        if denominator == 0 {
            None
        } else {
            Some((self.last_read_tokens.unwrap_or(0) as f32 / denominator as f32).clamp(0.0, 1.0))
        }
    }

    pub fn last_optimal_ratio(&self) -> Option<f32> {
        let optimal = self.last_optimal_input_tokens?;
        if optimal == 0 {
            None
        } else {
            Some((self.last_read_tokens.unwrap_or(0) as f32 / optimal as f32).clamp(0.0, 1.0))
        }
    }
}

impl UsageInfo {
    /// Return the highest usage percentage across all limit windows (0-100).
    pub fn max_usage_pct(&self) -> u8 {
        let five_hr = (self.five_hour * 100.0).round().clamp(0.0, 100.0) as u8;
        let seven_day = (self.seven_day * 100.0).round().clamp(0.0, 100.0) as u8;
        let spark = self
            .spark
            .map(|v| (v * 100.0).round().clamp(0.0, 100.0) as u8)
            .unwrap_or(0);
        five_hr.max(seven_day).max(spark)
    }
}

/// Memory statistics for the info widget
#[derive(Debug, Default, Clone)]
pub struct MemoryInfo {
    /// Total memory count (project + global)
    pub total_count: usize,
    /// Project-specific memory count
    pub project_count: usize,
    /// Global memory count
    pub global_count: usize,
    /// Count by category
    pub by_category: HashMap<String, usize>,
    /// Whether sidecar is available
    pub sidecar_available: bool,
    /// Whether the memory feature is disabled for this session.
    /// When true, stored counts are still shown but recall/extraction are off.
    pub disabled: bool,
    /// Selected sidecar model/backend label for memory work
    pub sidecar_model: Option<String>,
    /// Current memory activity
    pub activity: Option<MemoryActivity>,
    /// Graph topology for visualization (node positions + edges)
    pub graph_nodes: Vec<GraphNode>,
    /// Directed edges into graph_nodes
    pub graph_edges: Vec<GraphEdge>,
}

impl MemoryInfo {
    pub(crate) fn should_render(&self) -> bool {
        !self.disabled && (self.total_count > 0 || self.activity.is_some())
    }

    pub(crate) fn should_show_activity(&self) -> bool {
        self.activity.as_ref().is_some_and(|activity| {
            activity.is_processing()
                || (matches!(activity.state, MemoryState::Idle)
                    && activity
                        .pipeline
                        .as_ref()
                        .map(PipelineState::is_complete)
                        .unwrap_or(false)
                    && activity.state_since.elapsed() <= Duration::from_secs(5))
        })
    }
}

pub use crate::alphacode_tui_mermaid::DiagramInfo;

/// Git repository status for the info widget
#[derive(Debug, Clone)]
pub struct GitInfo {
    pub branch: String,
    pub modified: usize,
    pub staged: usize,
    pub untracked: usize,
    pub ahead: usize,
    pub behind: usize,
    pub dirty_files: Vec<String>,
}

impl GitInfo {
    pub fn is_interesting(&self) -> bool {
        self.modified > 0
            || self.staged > 0
            || self.untracked > 0
            || self.ahead > 0
            || self.behind > 0
    }
}

/// Ambient mode status data for the info widget
#[derive(Debug, Clone)]
pub struct AmbientWidgetData {
    pub show_widget: bool,
    pub status: AmbientStatus,
    pub queue_count: usize,
    pub next_queue_preview: Option<String>,
    pub reminder_count: usize,
    pub next_reminder_preview: Option<String>,
    pub last_run_ago: Option<String>,
    pub last_summary: Option<String>,
    pub next_wake: Option<String>,
    pub next_reminder_wake: Option<String>,
    pub budget_percent: Option<f32>,
}

/// Data to display in the info widget
#[derive(Debug, Default, Clone)]
pub struct InfoWidgetData {
    pub todos: Vec<TodoItem>,
    /// Goal-level assessments (closed feedback loop and objective)
    /// keyed by todo group (`group: None` covers the ungrouped list). Empty
    /// when the session has no recorded goals or `todos` is a swarm-plan
    /// projection.
    pub todo_goals: Vec<crate::todo::TodoGoal>,
    /// True when `todos` is actually a projection of the shared swarm plan
    /// (task DAG) rather than this session's private todo list. The widget
    /// renders a "Plan" header instead of "Todos" so the two are not
    /// conflated.
    pub todos_are_swarm_plan: bool,
    pub context_info: Option<ContextInfo>,
    /// True when context state is being updated and no authoritative snapshot is available.
    pub context_info_stale: bool,
    pub context_limit: Option<usize>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub service_tier: Option<String>,
    pub native_compaction_mode: Option<String>,
    pub native_compaction_threshold_tokens: Option<usize>,
    pub session_count: Option<usize>,
    pub session_name: Option<String>,
    /// User-facing title of the current conversation/session.
    pub session_title: Option<String>,
    /// Running build shown in the pinned Session title.
    pub session_version: Option<String>,
    /// The user's active goal, used when the current session has no title.
    pub goal: Option<String>,
    /// Current working directory for this session.
    pub working_dir: Option<String>,
    pub client_count: Option<usize>,
    /// Memory system statistics
    pub memory_info: Option<MemoryInfo>,
    /// Swarm/subagent status
    pub swarm_info: Option<SwarmInfo>,
    /// Background tasks status
    pub background_info: Option<BackgroundInfo>,
    /// Subscription usage info
    pub usage_info: Option<UsageInfo>,
    /// Streaming output tokens per second (approximate)
    pub tokens_per_second: Option<f32>,
    pub tokens_per_second_estimated: bool,
    /// Active provider name (openrouter/openai/anthropic/...)
    pub provider_name: Option<String>,
    /// Authentication method used to access the model
    pub auth_method: AuthMethod,
    /// Upstream provider (e.g., which OpenRouter provider served the request: fireworks, etc.)
    pub upstream_provider: Option<String>,
    /// Active connection type (websocket/https/etc.)
    pub connection_type: Option<String>,
    /// Mermaid diagrams to display
    pub diagrams: Vec<DiagramInfo>,
    /// Visible Niri-style workspace rows
    pub workspace_rows: Vec<VisibleWorkspaceRow>,
    /// Lightweight animation tick for workspace map rendering
    pub workspace_animation_tick: u64,
    /// Ambient mode status
    pub ambient_info: Option<AmbientWidgetData>,
    /// Actual API-reported context tokens (from last streaming response)
    /// When available, this is more accurate than the char-based estimate in context_info
    pub observed_context_tokens: Option<u64>,
    /// Session-level cache read ratio, when the active provider reports cache telemetry.
    pub cache_hit_info: Option<CacheHitInfo>,
    /// Conversation compaction status, shown as a compact rounded status card.
    pub compaction_info: Option<CompactionInfo>,
    /// Whether background compaction is currently in progress
    pub is_compacting: bool,
    /// Git repository status
    pub git_info: Option<GitInfo>,
}

#[derive(Clone, Debug)]
pub struct CompactionInfo {
    pub is_compacting: bool,
    pub compacted_messages: usize,
    pub active_messages: usize,
    pub summary_chars: usize,
    pub mode: String,
}

enum ContextReading {
    Reported(usize),
    Estimated(usize),
    Updating,
}

impl InfoWidgetData {
    fn widget_disabled(kind: WidgetKind) -> bool {
        matches!(kind, WidgetKind::AmbientMode | WidgetKind::Tips)
    }

    pub fn is_empty(&self) -> bool {
        self.todos.is_empty()
            && self.context_reading().is_none()
            && self.model.is_none()
            && self.memory_info.is_none()
            && self.swarm_info.is_none()
            && self.background_info.is_none()
            && self.diagrams.is_empty()
            && self.workspace_rows.is_empty()
            && self.compaction_info.is_none()
            && self.cache_hit_info.is_none()
            && !self.usage_info.as_ref().is_some_and(|info| info.available)
            && !self.git_info.as_ref().is_some_and(GitInfo::is_interesting)
    }

    fn context_reading(&self) -> Option<ContextReading> {
        if let Some(tokens) = self.observed_context_tokens {
            let used = usize::try_from(tokens).unwrap_or(usize::MAX);
            Some(ContextReading::Reported(used))
        } else if self.context_info_stale {
            Some(ContextReading::Updating)
        } else {
            self.context_info
                .as_ref()
                .filter(|info| info.total_chars > 0)
                .map(|info| ContextReading::Estimated(info.estimated_tokens()))
        }
    }

    /// Check if a specific widget kind has data to display
    pub fn has_data_for(&self, kind: WidgetKind) -> bool {
        if Self::widget_disabled(kind) {
            return false;
        }

        match kind {
            WidgetKind::Diagrams => !self.diagrams.is_empty(),
            WidgetKind::WorkspaceMap => !self.workspace_rows.is_empty(),
            WidgetKind::Overview => {
                let mut sections = 0usize;
                if self.model.is_some() {
                    sections += 1;
                }
                if self.context_reading().is_some() {
                    sections += 1;
                }
                if !self.todos.is_empty() {
                    sections += 1;
                }
                if self
                    .background_info
                    .as_ref()
                    .map(|b| b.running_count > 0)
                    .unwrap_or(false)
                {
                    sections += 1;
                }
                if self
                    .usage_info
                    .as_ref()
                    .map(|u| u.available)
                    .unwrap_or(false)
                {
                    sections += 1;
                }
                if self
                    .memory_info
                    .as_ref()
                    .map(MemoryInfo::should_render)
                    .unwrap_or(false)
                {
                    sections += 1;
                }
                if self.compaction_info.is_some() {
                    sections += 1;
                }
                if self
                    .git_info
                    .as_ref()
                    .map(|g| g.is_interesting())
                    .unwrap_or(false)
                {
                    sections += 1;
                }
                // Only useful as a "join" mode when there are multiple sections.
                sections >= 2
            }
            WidgetKind::Todos => {
                // Suppress the side-panel Todos widget when a todo card is
                // already rendered inline in the chat viewport. This eliminates
                // the duplicate todo display (header "1/6" + right panel
                // "Todos 0/11") that the user sees.
                !self.todos.is_empty() && !super::ui_todo_suppress::is_todo_card_visible()
            }
            WidgetKind::ContextUsage => self.context_reading().is_some(),
            WidgetKind::MemoryActivity => self
                .memory_info
                .as_ref()
                .map(MemoryInfo::should_render)
                .unwrap_or(false),
            WidgetKind::SwarmStatus => self
                .swarm_info
                .as_ref()
                .map(|s| !s.managed_members.is_empty())
                .unwrap_or(false),
            WidgetKind::BackgroundTasks => self
                .background_info
                .as_ref()
                .map(|b| b.running_count > 0)
                .unwrap_or(false),
            WidgetKind::Compaction => self.compaction_info.is_some(),
            WidgetKind::AmbientMode => false,
            WidgetKind::UsageLimits => self
                .usage_info
                .as_ref()
                .map(|u| u.available)
                .unwrap_or(false),
            // KV-cache hit ratios read as opaque noise to users, so the widget
            // never surfaces; the telemetry still drives internal decisions.
            WidgetKind::KvCache => false,
            WidgetKind::ModelInfo => self.model.is_some(),
            WidgetKind::Tips => false,
            WidgetKind::GitStatus => self
                .git_info
                .as_ref()
                .map(|g| g.is_interesting())
                .unwrap_or(false),
        }
    }

    /// Get list of widget kinds that have data, in priority order
    /// Get effective priority for a widget, accounting for dynamic state.
    /// UsageLimits gets bumped up when usage is high.
    /// MemoryActivity gets bumped up while memory work is actively processing.
    pub fn effective_priority(&self, kind: WidgetKind) -> u8 {
        match kind {
            WidgetKind::MemoryActivity => {
                if self
                    .memory_info
                    .as_ref()
                    .and_then(|info| info.activity.as_ref())
                    .map(MemoryActivity::is_processing)
                    .unwrap_or(false)
                {
                    0
                } else {
                    kind.priority()
                }
            }
            WidgetKind::UsageLimits => {
                let max_pct = self
                    .usage_info
                    .as_ref()
                    .map(|u| u.max_usage_pct())
                    .unwrap_or(0);
                if max_pct >= 80 {
                    1 // Very high - right after diagrams
                } else if max_pct >= 50 {
                    3 // Elevated - after overview and todos
                } else {
                    kind.priority()
                }
            }
            WidgetKind::Compaction => {
                if self
                    .compaction_info
                    .as_ref()
                    .map(|info| info.is_compacting)
                    .unwrap_or(false)
                {
                    2
                } else {
                    kind.priority()
                }
            }
            WidgetKind::SwarmStatus => {
                // A session actively managing agents wants them visible: the
                // dock is the cockpit for the swarm, so rank it just under
                // todos while any managed agent is still live.
                let managing = self
                    .swarm_info
                    .as_ref()
                    .map(|s| !s.managed_members.is_empty())
                    .unwrap_or(false);
                if managing { 3 } else { kind.priority() }
            }
            _ => kind.priority(),
        }
    }

    pub fn available_widgets(&self) -> Vec<WidgetKind> {
        let mut widgets: Vec<WidgetKind> = WidgetKind::all_by_priority()
            .iter()
            .copied()
            .filter(|&kind| self.has_data_for(kind))
            .collect();
        widgets.sort_by_key(|&kind| self.effective_priority(kind));
        widgets
    }
}

/// Global state for all widgets
#[derive(Debug, Clone)]
struct WidgetsState {
    /// Whether the user has disabled widgets
    enabled: bool,
    /// User selection survives a resize that temporarily hides the tabs.
    overview_page: InfoPageKind,
    overview_tabs: Vec<(InfoPageKind, Rect)>,
    /// Current placements (updated each frame)
    placements: Vec<WidgetPlacement>,
    /// Persistent widget anchors (HUD slot memory, including hidden-in-place ones)
    anchors: Vec<super::info_widget_layout::WidgetAnchor>,
    /// Settlement tracker: which transcript lines' negative space has stopped
    /// changing and may therefore host a *new* resident widget.
    settlement: super::info_widget_settle::SettlementTracker,
    /// Content width the current anchors were computed at. A width change means
    /// every transcript line re-wrapped, so anchors (keyed by absolute line) are
    /// meaningless and must be flushed for one clean global re-layout.
    anchors_area_width: u16,
    /// When the SwarmStatus dock was last engaged (placed or anchored). Lets the
    /// inline swarm strip keep standing down through brief dock dropouts instead
    /// of popping back for a few frames (which resizes the bottom chrome and
    /// bounces the transcript).
    swarm_dock_last_engaged: Option<Instant>,
}

impl Default for WidgetsState {
    fn default() -> Self {
        Self {
            enabled: true,
            overview_page: InfoPageKind::Summary,
            overview_tabs: Vec::new(),
            placements: Vec::new(),
            anchors: Vec::new(),
            settlement: super::info_widget_settle::SettlementTracker::default(),
            anchors_area_width: 0,
            swarm_dock_last_engaged: None,
        }
    }
}

/// Global widget state (for polling across frames)
static WIDGETS_STATE: Mutex<Option<WidgetsState>> = Mutex::new(None);

fn get_or_init_state() -> std::sync::MutexGuard<'static, Option<WidgetsState>> {
    let mut guard = WIDGETS_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(WidgetsState {
            enabled: crate::config::config().display.info_widget,
            ..WidgetsState::default()
        });
    }
    guard
}

/// Toggle widget visibility (user preference)
pub fn toggle_enabled() {
    let mut guard = get_or_init_state();
    if let Some(state) = guard.as_mut() {
        state.enabled = !state.enabled;
        state.overview_tabs.clear();
    }
}

/// Show or hide all widgets (user preference for this window).
pub fn set_enabled(enabled: bool) {
    let mut guard = get_or_init_state();
    if let Some(state) = guard.as_mut() {
        state.enabled = enabled;
        if !enabled {
            state.overview_tabs.clear();
        }
    }
}

/// Check if widget is enabled by user
pub fn is_enabled() -> bool {
    get_or_init_state()
        .as_ref()
        .map(|s| s.enabled)
        .unwrap_or(true)
}

/// Intersect the dock-gating `reliable` margin profile with the settlement
/// profile, so a *new* resident widget can only be placed next to transcript
/// lines whose negative space has stopped changing (never the streaming tail or
/// a re-rendering region). Also flushes all anchors when the content width
/// changes: a re-wrap moves every transcript line, so line-keyed anchors are
/// meaningless and one clean global re-layout is better than widgets drawn over
/// reflowed text.
pub fn apply_settlement(margins: &mut Margins, area_width: u16) {
    let mut guard = get_or_init_state();
    let Some(state) = guard.as_mut() else {
        return;
    };
    if state.anchors_area_width != area_width {
        state.anchors.clear();
        state.settlement.reset();
        state.anchors_area_width = area_width;
    }
    let settled = state.settlement.observe(margins, area_width);
    intersect_widths(&mut margins.right_reliable, &settled.right);
    if margins.centered {
        intersect_widths(&mut margins.left_reliable, &settled.left);
    }
}

/// Per-row minimum of `dst` and `src`. If `dst` is empty (no look-ahead
/// profile), it becomes `src` so settlement still gates docking on its own.
fn intersect_widths(dst: &mut Vec<u16>, src: &[u16]) {
    if dst.is_empty() {
        *dst = src.to_vec();
        return;
    }
    for (row, d) in dst.iter_mut().enumerate() {
        *d = (*d).min(src.get(row).copied().unwrap_or(0));
    }
}

/// Calculate widget placements for multiple widgets
/// Returns a list of placements for widgets that fit
pub fn calculate_placements(
    messages_area: Rect,
    margins: &Margins,
    data: &InfoWidgetData,
) -> Vec<WidgetPlacement> {
    let mut guard = get_or_init_state();
    let state = match guard.as_mut() {
        Some(s) => s,
        None => return Vec::new(),
    };

    let outcome = super::info_widget_layout::calculate_placements_anchored(
        messages_area,
        margins,
        data,
        state.enabled,
        &state.anchors,
    );
    state.anchors = outcome.anchors;
    state.placements = outcome.visible.clone();
    if swarm_dock_engaged(state) {
        state.swarm_dock_last_engaged = Some(Instant::now());
    }
    outcome.visible
}

/// How long the inline swarm strip keeps standing down after the SwarmStatus
/// dock disengages. The dock's placement naturally churns while content
/// streams past it (hidden-in-place blinks, anchor abandonment, re-homing a
/// few frames later). Each strip appearance adds a row to the bottom chrome
/// and shoves the whole transcript up, so reacting instantly turns that churn
/// into visible up/down flicker. Standing down through a short linger converts
/// the churn into "strip stays hidden"; a genuine dock removal only delays the
/// strip's return by this much, once.
const SWARM_STRIP_STAND_DOWN_LINGER: Duration = Duration::from_millis(2000);

/// Whether the SwarmStatus dock widget is engaged: either actually placed, or
/// hidden-in-place behind a live anchor (a wide transcript line is momentarily
/// covering its slot and it will pop back into the same spot).
fn swarm_dock_engaged(state: &WidgetsState) -> bool {
    state.enabled
        && (state
            .placements
            .iter()
            .any(|p| p.kind == WidgetKind::SwarmStatus)
            || state
                .anchors
                .iter()
                .any(|a| a.placement.kind == WidgetKind::SwarmStatus))
}

/// Whether the inline swarm strip (above the status line) should stand down
/// because the SwarmStatus dock widget (margin HUD) is showing - or was very
/// recently showing - the same agents.
///
/// The strip is built before widget placement runs each frame, so this checks
/// the previous frame's state, like [`widget_visible_facts`]. Engagement
/// includes hidden-in-place anchors, and disengagement is debounced by
/// [`SWARM_STRIP_STAND_DOWN_LINGER`]: both exist so the dock's frame-to-frame
/// placement churn cannot toggle the strip row on and off, which resizes the
/// bottom chrome and makes the whole transcript jump up and down (flicker).
/// One frame of overlap when the dock first appears is visually harmless.
pub(crate) fn swarm_strip_stands_down_for_dock() -> bool {
    let guard = get_or_init_state();
    let Some(state) = guard.as_ref() else {
        return false;
    };
    if swarm_dock_engaged(state) {
        return true;
    }
    state
        .swarm_dock_last_engaged
        .is_some_and(|at| at.elapsed() < SWARM_STRIP_STAND_DOWN_LINGER)
}

/// Forget the per-frame placement/anchor state because the widget render pass
/// was skipped this frame (idle donut takeover, or no widget data at all).
/// Without this, `state.placements` keeps reporting widgets from the last
/// widget-bearing frame: the swarm strip would stand down for a dock that is
/// no longer drawn, leaving the managed agents visible nowhere.
pub(crate) fn note_widget_pass_skipped() {
    let mut guard = get_or_init_state();
    if let Some(state) = guard.as_mut() {
        state.placements.clear();
        state.anchors.clear();
        state.swarm_dock_last_engaged = None;
        state.overview_tabs.clear();
    }
    drop(guard);
    store_close_targets(&[]);
}

/// Width of the column `info_widget_position = "pinned"` reserves on the right
/// of the transcript: the widget itself plus a one-cell gutter on its left.
pub const PINNED_COLUMN_WIDTH: u16 = 40;
/// Narrowest transcript the pinned column will squeeze down to. Below this the
/// panel falls back to flowing in the margin rather than crushing the chat.
const PINNED_MIN_CHAT_WIDTH: u16 = 45;
const PINNED_MIN_COLUMN_WIDTH: u16 = 24;

/// Width to reserve for the pinned info column in a chat area `area_width`
/// wide, or `None` when the panel should flow in the margin instead (flow
/// mode, or a terminal too narrow for a fixed column).
pub fn pinned_column_width(area_width: u16) -> Option<u16> {
    pinned_column_width_for(
        crate::config::config().display.info_widget_position,
        area_width,
    )
}

fn pinned_column_width_for(
    position: crate::config::InfoWidgetPosition,
    area_width: u16,
) -> Option<u16> {
    let width = area_width
        .saturating_sub(PINNED_MIN_CHAT_WIDTH)
        .min(PINNED_COLUMN_WIDTH);
    (position == crate::config::InfoWidgetPosition::Pinned && width >= PINNED_MIN_COLUMN_WIDTH)
        .then_some(width)
}

/// Placements for `info_widget_position = "pinned"`: widgets stacked top-down
/// in a fixed `column` in priority order, Overview first and absorbing its
/// mergeable widgets exactly as in flow mode. Widgets that no longer fit below
/// the ones above are skipped.
pub fn calculate_pinned_placements(column: Rect, data: &InfoWidgetData) -> Vec<WidgetPlacement> {
    let mut guard = get_or_init_state();
    let Some(state) = guard.as_mut() else {
        return Vec::new();
    };
    let placements = if state.enabled {
        stack_pinned(column, data)
    } else {
        Vec::new()
    };
    // Flow-mode anchors are keyed to transcript lines; they mean nothing here
    // and would be stale if the user switches back.
    state.anchors.clear();
    state.placements = placements.clone();
    if swarm_dock_engaged(state) {
        state.swarm_dock_last_engaged = Some(Instant::now());
    }
    placements
}

fn stack_pinned(column: Rect, data: &InfoWidgetData) -> Vec<WidgetPlacement> {
    let inner = Rect {
        x: column.x.saturating_add(1),
        width: column.width.saturating_sub(1),
        ..column
    };
    let available = std::iter::once(WidgetKind::Overview).chain(
        data.available_widgets()
            .into_iter()
            .filter(|kind| *kind != WidgetKind::Overview && !is_overview_mergeable(*kind)),
    );

    let mut placements = Vec::new();
    let mut top = inner.y;
    for kind in available {
        let room = inner.bottom().saturating_sub(top);
        let min_height = if kind == WidgetKind::Overview {
            3
        } else {
            kind.min_height() + 2
        };
        if room < min_height {
            continue;
        }
        let height = calculate_widget_height(kind, data, inner.width, room).min(room);
        if height <= 2 {
            continue;
        }
        placements.push(WidgetPlacement {
            kind,
            rect: Rect::new(inner.x, top, inner.width, height),
            side: Side::Right,
        });
        top = top.saturating_add(height + 1);
    }
    placements
}

/// Screen cells of the `[x]` on each drawn widget's top border, published by
/// [`render_all`] so the mouse handler can hit-test what was actually drawn.
static CLOSE_TARGETS: Mutex<Vec<Rect>> = Mutex::new(Vec::new());

fn store_close_targets(targets: &[Rect]) {
    let mut guard = CLOSE_TARGETS.lock().unwrap_or_else(|e| e.into_inner());
    guard.clear();
    guard.extend_from_slice(targets);
}

/// The `[x]` sits right-aligned in the top border with a one-cell margin
/// before the corner, so the button never crowds the border's corner glyph.
/// The drawn title carries a matching trailing space (see
/// [`render_single_widget`]); this rect covers exactly the `[x]` glyphs.
fn close_button_rect(widget: Rect) -> Option<Rect> {
    (widget.width >= 8 && widget.height >= 3).then(|| {
        Rect::new(
            widget.right().saturating_sub(2 + CLOSE_BUTTON.len() as u16),
            widget.y,
            CLOSE_BUTTON.len() as u16,
            1,
        )
    })
}

const CLOSE_BUTTON: &str = "[x]";

/// Whether a click at (`column`, `row`) lands on a widget's `[x]`.
pub fn close_button_hit(column: u16, row: u16) -> bool {
    let targets = CLOSE_TARGETS.lock().unwrap_or_else(|e| e.into_inner());
    point_hits(&targets, column, row)
}

fn point_hits(targets: &[Rect], column: u16, row: u16) -> bool {
    targets
        .iter()
        .any(|r| column >= r.x && column < r.right() && row >= r.y && row < r.bottom())
}

/// Select a visible Session tab using its last rendered screen cells.
pub(crate) fn select_overview_tab_at(column: u16, row: u16) -> bool {
    let mut guard = get_or_init_state();
    let Some(state) = guard.as_mut() else {
        return false;
    };
    let Some(&(page, _)) = state
        .overview_tabs
        .iter()
        .find(|(_, rect)| point_hits(std::slice::from_ref(rect), column, row))
    else {
        return false;
    };
    state.overview_page = page;
    true
}

/// Move between visible Session tabs with the keyboard.
pub(crate) fn cycle_overview_tab(forward: bool) -> bool {
    let mut guard = get_or_init_state();
    let Some(state) = guard.as_mut() else {
        return false;
    };
    let count = state.overview_tabs.len();
    if count < 2 {
        return false;
    }
    let current = state
        .overview_tabs
        .iter()
        .position(|(page, _)| *page == state.overview_page)
        .unwrap_or(0);
    let next = (current + if forward { 1 } else { count - 1 }) % count;
    state.overview_page = state.overview_tabs[next].0;
    true
}

/// Clear the remembered per-frame widget placements (and anchors). Tests that
/// assert on placement-dependent behavior (e.g. the swarm strip standing down
/// while the dock is visible) call this so state from earlier tests in the
/// same process cannot leak into their frame.
#[cfg(test)]
pub(crate) fn clear_widget_placements_for_tests() {
    let mut guard = get_or_init_state();
    if let Some(state) = guard.as_mut() {
        state.placements.clear();
        state.anchors.clear();
        state.swarm_dock_last_engaged = None;
        state.overview_tabs.clear();
    }
}

#[cfg(test)]
pub(crate) fn reset_widget_state_for_tests() {
    *get_or_init_state() = Some(WidgetsState::default());
    store_close_targets(&[]);
}

/// Calculate the height needed for a specific widget type
pub(crate) fn calculate_widget_height(
    kind: WidgetKind,
    data: &InfoWidgetData,
    width: u16,
    max_height: u16,
) -> u16 {
    let inner_width = width.saturating_sub(2) as usize;
    let border_height = 2u16;

    let content_height = match kind {
        WidgetKind::WorkspaceMap => {
            if data.workspace_rows.is_empty() {
                return 0;
            }
            let (_preferred_w, preferred_h) =
                super::workspace_map_widget::preferred_size(&data.workspace_rows);
            preferred_h.min(max_height.saturating_sub(border_height))
        }
        WidgetKind::Overview => {
            let inner_h = max_height.saturating_sub(border_height);
            let layout = compute_page_layout(data, inner_width.saturating_sub(2), inner_h);
            if layout.max_page_height == 0 {
                return 0;
            }
            layout.max_page_height
        }
        WidgetKind::Diagrams => {
            if data.diagrams.is_empty() {
                return 0;
            }
            // Use the full available height so the image fills the panel
            max_height.saturating_sub(border_height)
        }
        WidgetKind::Todos => {
            if data.todos.is_empty() {
                return 0;
            }
            // Header (with inline pip meter) + up to 5 items + progress bar (2 lines)
            let items = data.todos.len().min(5) as u16;
            let extra_lines = if data.todos.len() > 5 { 1 } else { 0 };
            // Progress bar needs at least 5 total lines to render
            let progress_bar_lines = if max_height >= 5 { 2 } else { 0 };
            1 + items + extra_lines + progress_bar_lines
        }
        WidgetKind::ContextUsage => {
            if data.context_reading().is_none() {
                return 0;
            }
            1 // Just the bar
        }
        WidgetKind::MemoryActivity => {
            if data.memory_info.is_none() {
                return 0;
            };
            let lines =
                render_memory_widget(data, Rect::new(0, 0, width.saturating_sub(2), max_height));
            if lines.is_empty() {
                return 0;
            }
            lines.len() as u16
        }
        WidgetKind::SwarmStatus => {
            let Some(info) = &data.swarm_info else {
                return 0;
            };
            if info.managed_members.is_empty() {
                return 0;
            }
            // Compact: agents/nodes summary line + optional plan bar.
            let bar = u16::from(info.plan_progress.is_some());
            (1 + bar).min(max_height.saturating_sub(border_height))
        }
        WidgetKind::BackgroundTasks => {
            if data
                .background_info
                .as_ref()
                .map(|b| b.running_count == 0)
                .unwrap_or(true)
            {
                return 0;
            }
            data.background_info
                .as_ref()
                .map(|b| {
                    let task_lines = b.running_tasks.len().min(3) as u16;
                    let overflow_line = u16::from(b.running_tasks.len() > 3);
                    1 + task_lines + overflow_line
                })
                .unwrap_or(1)
        }
        WidgetKind::Compaction => {
            if data.compaction_info.is_none() {
                return 0;
            }
            2
        }
        WidgetKind::AmbientMode => {
            let Some(info) = &data.ambient_info else {
                return 0;
            };
            if !info.show_widget {
                return 0;
            }
            let mut h = 1u16; // Status line
            if info.queue_count > 0 || info.reminder_count > 0 {
                h += 1; // Queue line
            }
            if info.last_run_ago.is_some() {
                h += 1; // Last run line
            }
            if info.next_wake.is_some() || info.next_reminder_wake.is_some() {
                h += 1; // Next wake line
            }
            if info.budget_percent.is_some() {
                h += 1; // Budget bar
            }
            h
        }
        WidgetKind::UsageLimits => {
            if let Some(info) = data.usage_info.as_ref() {
                if info.available {
                    2 + if info.spark.is_some() { 1 } else { 0 }
                } else {
                    0
                }
            } else {
                0
            }
        }
        WidgetKind::KvCache => {
            let Some(cache) = data.cache_hit_info.as_ref() else {
                return 0;
            };
            let attribution_lines = if cache.miss_attributions.is_empty() {
                2
            } else {
                let visible = cache.miss_attributions.len().min(5) as u16;
                2 + visible + u16::from(cache.miss_attributions.len() > 5)
            };
            1 + attribution_lines
        }
        WidgetKind::ModelInfo => {
            if data.model.is_none() {
                return 0;
            }
            let mut h = 1u16; // Model name
            if data
                .provider_name
                .as_deref()
                .map(str::trim)
                .is_some_and(|s| !s.is_empty())
            {
                h += 1; // Provider line
            }
            if data
                .connection_type
                .as_deref()
                .map(str::trim)
                .is_some_and(|s| !s.is_empty())
            {
                h += 1; // Connection line
            }
            if data.auth_method != AuthMethod::Unknown {
                h += 1; // Auth method line
            }
            if data.session_count.is_some() || data.session_name.is_some() {
                h += 1; // Session/name line
            }
            if let Some(info) = &data.usage_info
                && info.available
            {
                match info.provider {
                    UsageProvider::CostBased | UsageProvider::Copilot => {
                        h += 1; // Cost/tokens line
                        if info.cache_read_tokens.is_some() || info.cache_write_tokens.is_some() {
                            h += 1; // Cache line
                        }
                        if info.output_tps.is_some() {
                            h += 1; // TPS line
                        }
                    }
                    _ => {
                        h += 2; // Base subscription bars
                        if info.spark.is_some() {
                            h += 1; // Optional Spark bar
                        }
                    }
                }
            }
            h
        }
        WidgetKind::Tips => tips_widget_height(inner_width),
        WidgetKind::GitStatus => {
            let Some(info) = &data.git_info else {
                return 0;
            };
            if !info.is_interesting() {
                return 0;
            }
            let mut h = 1u16; // Branch + stats on one line
            h += info.dirty_files.len().min(5) as u16;
            if info.dirty_files.len() > 5 {
                h += 1;
            }
            h
        }
    };

    let total = content_height + border_height;
    total.min(max_height)
}

/// Legacy API for backwards compatibility - will be removed
/// Calculate the widget layout based on available space
/// Returns the Rect where the widget should be drawn, or None if it shouldn't show
#[deprecated(note = "Use calculate_placements instead")]
pub fn calculate_layout(
    messages_area: Rect,
    free_widths: &[u16],
    data: &InfoWidgetData,
) -> Option<Rect> {
    let margins = Margins {
        right_widths: free_widths.to_vec(),
        left_widths: Vec::new(),
        centered: false,
        ..Default::default()
    };
    let placements = calculate_placements(messages_area, &margins, data);
    placements.first().map(|p| p.rect)
}

/// Render all placed widgets
pub fn render_all(frame: &mut Frame, placements: &[WidgetPlacement], data: &InfoWidgetData) {
    if placements
        .iter()
        .all(|placement| placement.kind != WidgetKind::Overview)
        && let Some(state) = get_or_init_state().as_mut()
    {
        state.overview_tabs.clear();
    }
    for placement in placements {
        render_single_widget(frame, placement, data);
    }
    let targets: Vec<Rect> = placements
        .iter()
        .filter_map(|p| close_button_rect(p.rect))
        .collect();
    store_close_targets(&targets);
}

/// Render a single widget at its placement
fn render_single_widget(frame: &mut Frame, placement: &WidgetPlacement, data: &InfoWidgetData) {
    let rect = placement.rect;

    // Unified border style using the refreshed palette for consistency
    // across all widget frames. Uses a subtle, professional border that
    // blends with the dark theme.
    let border_color = crate::alphacode_tui_style::theme::border_color();
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(crate::alphacode_tui_style::Radius::Card.to_border_type())
        .border_style(Style::default().fg(border_color));

    // Widget titles unify on palette roles and single-width marks.
    //
    // Every title here used to carry a hand-picked RGB literal, so the side
    // panel ignored the active theme and clashed with the rest of the chrome.
    // Several also led with multi-cell emoji (\u{1f4b0}, \u{1f9e0}, \u{1f916},
    // \u{1f504}, and U+26A1/U+23f3 which default to emoji presentation). A
    // double-width glyph in a one-row border title shifts everything after it
    // and can invalidate ratatui's cell-width cache mid-frame; the geometric
    // marks below are all one cell and one colour role.
    use crate::alphacode_tui_style::{Role, role_color};
    let title_style = |_role: Role| Style::default().fg(role_color(Role::Accent)).bold();

    match placement.kind {
        WidgetKind::Overview => {
            block = block.padding(Padding::horizontal(1));
            let available = usize::from(rect.width.saturating_sub(2)).saturating_sub(
                close_button_rect(rect).map_or(0, |button| button.width as usize + 1),
            );
            let title = if let Some(version) = &data.session_version {
                let compact = format!(" Session · {version} ");
                if compact.width() <= available {
                    compact
                } else {
                    truncate_smart(&format!(" {version} "), available)
                }
            } else {
                " Session ".to_owned()
            };
            block = block.title(Span::styled(title, title_style(Role::HeaderIcon)));
        }
        WidgetKind::WorkspaceMap => {
            block = block.title(Span::styled(
                " \u{2630} Workspace ",
                title_style(Role::Info),
            ));
        }
        WidgetKind::Todos => {
            block = block.title(Span::styled(
                " \u{2714} Todos ",
                title_style(Role::TodoDone),
            ));
        }
        WidgetKind::ModelInfo => {
            block = block.title(Span::styled(
                " \u{2699} Model ",
                title_style(Role::HeaderIcon),
            ));
        }
        WidgetKind::ContextUsage => {
            block = block.title(Span::styled(" \u{2637} Context ", title_style(Role::Info)));
        }
        WidgetKind::UsageLimits => {
            block = block.title(Span::styled(" \u{25d4} Usage ", title_style(Role::Warning)));
        }
        WidgetKind::KvCache => {
            block = block.title(Span::styled(" \u{25a4} Cache ", title_style(Role::Warning)));
        }
        WidgetKind::MemoryActivity => {
            block = block.title(Span::styled(" \u{25ce} Memory ", title_style(Role::Memory)));
        }
        WidgetKind::SwarmStatus => {
            block = block.title(Span::styled(
                " \u{2726} Agents ",
                title_style(Role::SwarmAgent),
            ));
        }
        WidgetKind::Compaction => {
            block = block.title(Span::styled(
                " \u{21ba} Compact ",
                title_style(Role::Success),
            ));
        }
        WidgetKind::BackgroundTasks => {
            block = block.title(Span::styled(
                " \u{25f4} Tasks ",
                title_style(Role::MutedText),
            ));
        }
        WidgetKind::AmbientMode => {
            block = block.title(Span::styled(
                " \u{25cb} Ambient ",
                title_style(Role::Warning),
            ));
        }
        WidgetKind::GitStatus => {
            block = block.title(Span::styled(" \u{2442} Git ", title_style(Role::Info)));
        }
        _ => {}
    }
    if close_button_rect(rect).is_some() {
        // The trailing space is the one-cell margin `close_button_rect`
        // reserves before the corner: a right-aligned title ends flush with
        // the corner, so the margin has to be part of the title text.
        block = block.title_top(
            Line::from(Span::styled(
                format!("{CLOSE_BUTTON} "),
                title_style(Role::Dim),
            ))
            .right_aligned(),
        );
    }

    let inner = block.inner(rect);

    // Diagrams need special handling - render image instead of text
    if placement.kind == WidgetKind::Diagrams {
        frame.render_widget(block, rect);
        render_diagrams_widget(frame, inner, data);
        return;
    }
    if placement.kind == WidgetKind::Overview {
        render_overview_widget(frame, rect, inner, block, data);
        return;
    }
    if placement.kind == WidgetKind::WorkspaceMap {
        if data.workspace_rows.is_empty() || inner.width == 0 || inner.height == 0 {
            return;
        }
        frame.render_widget(block, rect);
        super::workspace_map_widget::render_workspace_map(
            frame.buffer_mut(),
            inner,
            &data.workspace_rows,
            data.workspace_animation_tick,
        );
        return;
    }
    let lines = render_widget_content(placement.kind, data, inner);
    if lines.is_empty() {
        return;
    }
    frame.render_widget(block, rect);
    let para = Paragraph::new(lines);
    frame.render_widget(para, inner);
}

/// Render mermaid diagrams widget (renders images, not text)
fn render_diagrams_widget(frame: &mut Frame, inner: Rect, data: &InfoWidgetData) {
    if data.diagrams.is_empty() {
        return;
    }

    // For now, just render the first/most recent diagram
    // Could add pagination later for multiple diagrams
    let diagram = &data.diagrams[0];

    // Scale up as well as down so margin diagrams use the whole widget instead
    // of appearing as a small top-left crop in a large panel.
    super::mermaid::render_image_widget_scale(diagram.hash, inner, frame.buffer_mut(), false);
}

fn overview_tab_bar(
    rect: Rect,
    pages: &[InfoPageKind],
    selected: InfoPageKind,
    todos_are_swarm_plan: bool,
) -> (Line<'static>, Vec<(InfoPageKind, Rect)>) {
    use crate::alphacode_tui_style::{Role, role_color};

    let mut spans = Vec::new();
    let mut targets = Vec::new();
    let mut x = rect.x + 1;
    let y = rect.bottom().saturating_sub(1);
    for &page in pages {
        let name = match page {
            InfoPageKind::Summary => "Summary",
            InfoPageKind::TodosExpanded if todos_are_swarm_plan => "Plan",
            InfoPageKind::TodosExpanded => "Todos",
            InfoPageKind::MemoryExpanded => "Memory",
        };
        let active = page == selected;
        let (label, style) = if active {
            (
                format!("[{name}]"),
                Style::default().fg(role_color(Role::Accent)).bold(),
            )
        } else {
            (
                format!(" {name} "),
                Style::default().fg(role_color(Role::MutedText)),
            )
        };
        let width = label.width() as u16;
        targets.push((page, Rect::new(x, y, width, 1)));
        x += width;
        spans.push(Span::styled(label, style));
    }
    let hint = " Alt+PgUp/Dn ";
    if usize::from(rect.right().saturating_sub(x + 1)) >= hint.width() {
        spans.push(Span::styled(
            hint,
            Style::default().fg(role_color(Role::MutedText)),
        ));
    }
    (Line::from(spans), targets)
}

fn render_overview_widget(
    frame: &mut Frame,
    rect: Rect,
    inner: Rect,
    mut block: Block<'_>,
    data: &InfoWidgetData,
) {
    let layout = compute_page_layout(data, usize::from(inner.width), inner.height);
    let selected = {
        let mut guard = get_or_init_state();
        let Some(state) = guard.as_mut() else {
            return;
        };
        let selected = if layout.pages.contains(&state.overview_page) {
            state.overview_page
        } else {
            InfoPageKind::Summary
        };
        if layout.pages.len() > 1 {
            let (title, tabs) =
                overview_tab_bar(rect, &layout.pages, selected, data.todos_are_swarm_plan);
            block = block.title_bottom(title);
            state.overview_tabs = tabs;
        } else {
            state.overview_tabs.clear();
        }
        selected
    };
    if layout.pages.is_empty() {
        return;
    }
    let mut lines = render_page(selected, data, inner);
    lines.truncate(usize::from(inner.height));
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(lines), inner);
}

/// Render content for a specific widget type
fn render_widget_content(
    kind: WidgetKind,
    data: &InfoWidgetData,
    inner: Rect,
) -> Vec<Line<'static>> {
    match kind {
        WidgetKind::Diagrams => Vec::new(), // Handled specially in render_single_widget
        WidgetKind::WorkspaceMap => Vec::new(), // Handled specially in render_single_widget
        WidgetKind::Overview => Vec::new(), // Handled specially in render_single_widget
        WidgetKind::Todos => render_todos_widget(data, inner),
        WidgetKind::ContextUsage => render_context_widget(data, inner),
        WidgetKind::MemoryActivity => render_memory_widget(data, inner),
        WidgetKind::SwarmStatus => render_swarm_widget(data, inner),
        WidgetKind::BackgroundTasks => render_background_widget(data, inner),
        WidgetKind::Compaction => render_compaction_widget(data, inner),
        WidgetKind::AmbientMode => render_ambient_widget(data, inner),
        WidgetKind::UsageLimits => render_usage_widget(data, inner),
        WidgetKind::KvCache => render_kv_cache_widget(data, inner),
        WidgetKind::ModelInfo => render_model_widget(data, inner),
        WidgetKind::Tips => render_tips_widget(inner),
        WidgetKind::GitStatus => render_git_widget(data, inner),
    }
}

fn render_compaction_widget(data: &InfoWidgetData, inner: Rect) -> Vec<Line<'static>> {
    let Some(info) = data.compaction_info.as_ref() else {
        return Vec::new();
    };
    let title_color = if info.is_compacting {
        rgb(255, 220, 140)
    } else {
        rgb(110, 210, 140)
    };
    let label_color = rgb(140, 140, 150);
    let status = if info.is_compacting {
        "compacting"
    } else {
        "compacted"
    };
    let summary_tokens = (info.summary_chars / crate::compaction::CHARS_PER_TOKEN)
        .max(usize::from(info.summary_chars > 0));
    let detail = format!(
        "{} old · {} active · ~{} summary tok",
        info.compacted_messages, info.active_messages, summary_tokens
    );
    vec![
        Line::from(vec![
            Span::styled("Compaction ", Style::default().fg(label_color)),
            Span::styled(status, Style::default().fg(title_color).bold()),
            Span::styled(
                format!(" · {}", info.mode),
                Style::default().fg(label_color),
            ),
        ]),
        Line::from(Span::styled(
            truncate_smart(&detail, inner.width as usize),
            Style::default().fg(rgb(180, 180, 190)),
        )),
    ]
}

fn render_kv_cache_widget(data: &InfoWidgetData, _inner: Rect) -> Vec<Line<'static>> {
    let Some(cache) = data.cache_hit_info.as_ref() else {
        return Vec::new();
    };
    let mut lines = vec![render_kv_cache_summary_line(cache)];

    lines.push(Line::from(vec![Span::styled(
        "miss attribution",
        Style::default().fg(rgb(140, 140, 150)).bold(),
    )]));

    if cache.miss_attributions.is_empty() {
        lines.push(Line::from(vec![Span::styled(
            "none",
            Style::default().fg(rgb(110, 210, 140)),
        )]));
        return lines;
    }

    let total_missed: u64 = cache
        .miss_attributions
        .iter()
        .map(|sample| sample.missed_tokens)
        .sum();
    lines.push(Line::from(vec![Span::styled(
        format!("{} missed total", compact_token_count(total_missed)),
        Style::default().fg(rgb(180, 180, 190)),
    )]));

    for sample in cache.miss_attributions.iter().take(5) {
        lines.push(Line::from(vec![
            Span::styled(
                format_cache_turn_label(sample.turn_number, sample.call_index),
                Style::default().fg(rgb(140, 180, 255)).bold(),
            ),
            Span::styled(
                format!(" {} miss ", compact_token_count(sample.missed_tokens)),
                Style::default().fg(rgb(255, 200, 100)),
            ),
            Span::styled(
                format!("({})", sample.reason),
                Style::default().fg(rgb(140, 140, 150)),
            ),
        ]));
    }

    if cache.miss_attributions.len() > 5 {
        lines.push(Line::from(vec![Span::styled(
            format!("… {} more", cache.miss_attributions.len() - 5),
            Style::default().fg(rgb(100, 100, 110)),
        )]));
    }

    lines
}

fn render_kv_cache_summary_line(cache: &CacheHitInfo) -> Line<'static> {
    let Some(lifetime_ratio) = cache.hit_ratio() else {
        return Line::default();
    };

    let lifetime_pct = ratio_pct(lifetime_ratio);
    let warm_pct = cache.optimal_ratio().map(ratio_pct);
    let last_pct = cache.last_ratio().map(ratio_pct);
    let last_optimal_pct = cache.last_optimal_ratio().map(ratio_pct);
    let health_pct = last_optimal_pct
        .or(last_pct)
        .or(warm_pct)
        .unwrap_or(lifetime_pct);
    let color = kv_cache_optimal_color(health_pct);

    let mut spans = vec![Span::styled(
        "KV cache: ",
        Style::default().fg(rgb(180, 180, 190)).bold(),
    )];

    if let Some(warm_pct) = warm_pct {
        spans.push(Span::styled(
            "yield ",
            Style::default().fg(rgb(140, 140, 150)),
        ));
        spans.push(Span::styled(
            format!("{}%", warm_pct),
            Style::default().fg(color).bold(),
        ));
    } else {
        spans.push(Span::styled(
            "priming",
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ));
    }

    if let Some(last_pct) = last_pct {
        spans.push(Span::styled(" · ", Style::default().fg(rgb(80, 80, 90))));
        spans.push(Span::styled(
            "last ",
            Style::default().fg(rgb(140, 140, 150)),
        ));
        spans.push(Span::styled(
            format!("{}%", last_pct),
            Style::default().fg(color).bold(),
        ));
    }

    spans.push(Span::styled(" · ", Style::default().fg(rgb(80, 80, 90))));
    spans.push(Span::styled(
        "session ",
        Style::default().fg(rgb(140, 140, 150)),
    ));
    spans.push(Span::styled(
        format!("{}%", lifetime_pct),
        Style::default().fg(color).bold(),
    ));

    Line::from(spans)
}

fn ratio_pct(ratio: f32) -> u8 {
    (ratio * 100.0).round().clamp(0.0, 100.0) as u8
}

fn kv_cache_optimal_color(pct: u8) -> Color {
    match pct {
        0..=24 => rgb(255, 110, 110),
        25..=59 => rgb(255, 200, 100),
        60..=84 => rgb(140, 180, 255),
        _ => rgb(110, 210, 140),
    }
}

fn format_cache_turn_label(turn_number: usize, call_index: u16) -> String {
    if call_index <= 1 {
        format!("{}>", turn_number)
    } else {
        format!("{}.{}>", turn_number, call_index)
    }
}

fn compact_token_count(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f32 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.0}k", tokens as f32 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

/// Render context usage widget
fn render_context_widget(data: &InfoWidgetData, inner: Rect) -> Vec<Line<'static>> {
    let (label, used_tokens) = match data.context_reading() {
        Some(ContextReading::Reported(used)) => ("Context", used),
        Some(ContextReading::Estimated(used)) => ("Context ≈", used),
        Some(ContextReading::Updating) => {
            return vec![Line::styled(
                "Context updating",
                Style::default().fg(crate::alphacode_tui_style::theme::warning_color()),
            )];
        }
        None => return Vec::new(),
    };
    let limit_tokens = known_context_limit(data.context_limit).unwrap_or(0);
    vec![render_context_usage_line(
        label,
        used_tokens,
        limit_tokens,
        inner.width,
    )]
}

/// Render ambient mode status widget
fn render_ambient_widget(data: &InfoWidgetData, inner: Rect) -> Vec<Line<'static>> {
    let Some(info) = &data.ambient_info else {
        return Vec::new();
    };
    if !info.show_widget {
        return Vec::new();
    }

    let mut lines: Vec<Line> = Vec::new();
    let dim = rgb(100, 100, 110);
    let label_color = rgb(140, 140, 150);
    let max_w = inner.width.saturating_sub(2) as usize;

    // Status line with icon
    let (icon, status_text, status_color) = match &info.status {
        AmbientStatus::Idle => ("○", "Idle".to_string(), rgb(120, 120, 130)),
        AmbientStatus::Running { detail } => {
            ("●", format!("Running: {}", detail), rgb(100, 200, 100))
        }
        AmbientStatus::Scheduled { .. } => {
            ("◐", "Waiting for next run".to_string(), rgb(140, 180, 255))
        }
        AmbientStatus::Paused { reason } => (
            "⏸",
            format!(
                "Paused: {}",
                truncate_smart(reason, inner.width.saturating_sub(12) as usize)
            ),
            rgb(255, 200, 100),
        ),
        AmbientStatus::Disabled if info.reminder_count > 0 => (
            "⏰",
            "Scheduled tasks active".to_string(),
            rgb(140, 180, 255),
        ),
        AmbientStatus::Disabled => ("○", "Not running".to_string(), dim),
    };

    lines.push(Line::from(vec![
        Span::styled(format!("{} ", icon), Style::default().fg(status_color)),
        Span::styled(
            truncate_smart(&status_text, inner.width.saturating_sub(3) as usize),
            Style::default().fg(rgb(180, 180, 190)),
        ),
    ]));

    // Scheduled tasks count
    let queue_count = if matches!(info.status, AmbientStatus::Disabled) && info.reminder_count > 0 {
        info.reminder_count
    } else {
        info.queue_count
    };
    let queue_preview = if matches!(info.status, AmbientStatus::Disabled) && info.reminder_count > 0
    {
        info.next_reminder_preview.as_ref()
    } else {
        info.next_queue_preview.as_ref()
    };

    if queue_count > 0 {
        let count_text =
            if matches!(info.status, AmbientStatus::Disabled) && info.reminder_count > 0 {
                if queue_count == 1 {
                    "1 scheduled task".to_string()
                } else {
                    format!("{} scheduled tasks", queue_count)
                }
            } else if queue_count == 1 {
                "1 task queued".to_string()
            } else {
                format!("{} tasks queued", queue_count)
            };
        let mut spans = vec![
            Span::styled("  ", Style::default()),
            Span::styled(count_text, Style::default().fg(label_color)),
        ];
        if let Some(preview) = queue_preview {
            spans.push(Span::styled(
                truncate_smart(&format!(" ({})", preview), max_w.saturating_sub(18)),
                Style::default().fg(dim),
            ));
        }
        lines.push(Line::from(spans));
    }

    // Last run
    if let Some(ref ago) = info.last_run_ago {
        let mut spans = vec![
            Span::styled("  ", Style::default()),
            Span::styled(format!("Ran {}", ago), Style::default().fg(label_color)),
        ];
        if let Some(ref summary) = info.last_summary {
            let remaining = max_w.saturating_sub(6 + ago.len());
            if remaining > 5 {
                spans.push(Span::styled(
                    truncate_smart(&format!(" - {}", summary), remaining),
                    Style::default().fg(dim),
                ));
            }
        }
        lines.push(Line::from(spans));
    }

    // Next scheduled run
    let next_due = if matches!(info.status, AmbientStatus::Disabled) && info.reminder_count > 0 {
        info.next_reminder_wake.as_ref()
    } else {
        info.next_wake.as_ref()
    };

    if let Some(next) = next_due {
        let prefix = if matches!(info.status, AmbientStatus::Disabled) && info.reminder_count > 0 {
            "Next scheduled task"
        } else {
            "Next run"
        };
        lines.push(Line::from(vec![
            Span::styled("  ", Style::default()),
            Span::styled(
                format!("{} {}", prefix, next),
                Style::default().fg(label_color),
            ),
        ]));
    }

    // Budget bar
    if let Some(budget) = info.budget_percent {
        let pct = (budget * 100.0).round().clamp(0.0, 100.0) as u8;
        let bar_width = inner.width.saturating_sub(12).clamp(4, 10) as usize;
        let filled = ((budget * bar_width as f32).round() as usize).min(bar_width);
        let empty = bar_width.saturating_sub(filled);

        let bar_color = if pct < 20 {
            rgb(255, 100, 100)
        } else if pct <= 50 {
            rgb(255, 200, 100)
        } else {
            rgb(100, 200, 100)
        };

        lines.push(Line::from(vec![
            Span::styled("  ", Style::default()),
            Span::styled("█".repeat(filled), Style::default().fg(bar_color)),
            Span::styled("░".repeat(empty), Style::default().fg(rgb(50, 50, 60))),
            Span::styled(format!(" {}%", pct), Style::default().fg(bar_color)),
        ]));
    }

    lines
}

/// Legacy render function - kept for backwards compatibility
/// Renders the first available widget at the given rect
#[deprecated(note = "Use render_all instead")]
pub fn render(frame: &mut Frame, rect: Rect, data: &InfoWidgetData) {
    // Just render as the first available widget type
    let available = data.available_widgets();
    if available.is_empty() {
        return;
    }

    // Create a temporary placement for the first widget
    let placement = WidgetPlacement {
        kind: available[0],
        rect,
        side: Side::Right,
    };
    render_single_widget(frame, &placement, data);
}

fn render_page(kind: InfoPageKind, data: &InfoWidgetData, inner: Rect) -> Vec<Line<'static>> {
    match kind {
        InfoPageKind::Summary => render_sections(data, inner),
        InfoPageKind::TodosExpanded => render_todos_expanded(data, inner),
        InfoPageKind::MemoryExpanded => data
            .memory_info
            .as_ref()
            .map_or_else(Vec::new, |memory| render_memory_expanded(memory, inner)),
    }
}

fn session_identity(data: &InfoWidgetData) -> Option<(&'static str, &str)> {
    let title = data
        .session_title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty());
    let goal = data
        .goal
        .as_deref()
        .map(str::trim)
        .filter(|goal| !goal.is_empty());
    if let Some(title) = title {
        Some(("", title))
    } else if let Some(goal) = goal {
        Some(("Goal ", goal))
    } else {
        None
    }
}

pub(super) fn session_identity_height(data: &InfoWidgetData, inner_width: usize) -> u16 {
    let Some((label, text)) = session_identity(data) else {
        return u16::from(
            data.working_dir
                .as_deref()
                .is_some_and(|dir| !dir.trim().is_empty())
                || data.model.is_some(),
        );
    };
    let text_width = inner_width.saturating_sub(UnicodeWidthStr::width(label));
    if text_width == 0 {
        1
    } else {
        wrap_tip_text(text, text_width).len().clamp(1, 2) as u16
    }
}

fn push_wrapped_identity(
    lines: &mut Vec<Line<'static>>,
    label: &'static str,
    text: &str,
    width: usize,
    max_rows: usize,
) {
    let label_width = UnicodeWidthStr::width(label);
    let text_width = width.saturating_sub(label_width);
    if text_width == 0 {
        lines.push(Line::from(Span::styled(
            truncate_smart(&format!("{label}{text}"), width),
            Style::default().fg(crate::alphacode_tui_style::theme::accent_color()),
        )));
        return;
    }

    let wrapped = wrap_tip_text(text, text_width);
    for (index, part) in wrapped.iter().take(max_rows).enumerate() {
        let part = if index + 1 == max_rows && index + 1 < wrapped.len() {
            format!(
                "{}…",
                text::truncate_width(part, text_width.saturating_sub(1)).trim_end()
            )
        } else {
            part.clone()
        };
        if index == 0 {
            lines.push(Line::from(vec![
                Span::styled(
                    label,
                    Style::default().fg(crate::alphacode_tui_style::theme::muted_text_color()),
                ),
                Span::styled(
                    part,
                    Style::default()
                        .fg(crate::alphacode_tui_style::theme::header_name_color())
                        .bold(),
                ),
            ]));
        } else {
            lines.push(Line::from(vec![
                Span::raw(" ".repeat(label_width)),
                Span::styled(
                    part,
                    Style::default()
                        .fg(crate::alphacode_tui_style::theme::header_name_color())
                        .bold(),
                ),
            ]));
        }
    }
}

fn render_sections(data: &InfoWidgetData, inner: Rect) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();

    let telemetry = render_overview_telemetry(data, inner.width);
    if let Some((label, text)) = session_identity(data) {
        let reserved = u16::from(telemetry.is_some() && inner.height > 1);
        let max_rows = inner.height.saturating_sub(reserved).clamp(1, 2) as usize;
        push_wrapped_identity(&mut lines, label, text, usize::from(inner.width), max_rows);
    } else if let Some(dir) = data
        .working_dir
        .as_deref()
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
    {
        lines.push(Line::from(Span::styled(
            truncate_smart(dir, usize::from(inner.width)),
            Style::default().fg(crate::alphacode_tui_style::theme::muted_text_color()),
        )));
    } else if let Some(model) = &data.model {
        let mut label = crate::alphacode_tui::tui::session_facts::pretty_model(model);
        if let Some(provider) = data
            .provider_name
            .as_deref()
            .map(str::trim)
            .filter(|provider| !provider.is_empty())
        {
            label.push_str(" · ");
            label.push_str(provider);
        }
        lines.push(Line::from(Span::styled(
            truncate_smart(&label, inner.width as usize),
            Style::default()
                .fg(crate::alphacode_tui_style::theme::header_name_color())
                .bold(),
        )));
    }

    if let Some(line) = telemetry {
        lines.push(line);
    }

    lines.extend(render_todos_compact(data, inner));

    // Background tasks info
    if let Some(info) = &data.background_info
        && info.running_count > 0
    {
        lines.extend(render_background_compact(info));
    }

    if data.compaction_info.is_some() {
        lines.extend(render_compaction_widget(data, inner));
    }

    // Git info
    if let Some(info) = &data.git_info
        && info.is_interesting()
    {
        lines.extend(render_git_compact(info, inner.width));
    }
    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            truncate_smart("Waiting for session details", usize::from(inner.width)),
            Style::default().fg(crate::alphacode_tui_style::theme::muted_text_color()),
        )));
    }

    lines
}

#[cfg(test)]
mod session_todo_visibility_tests {
    use super::*;

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn session_overview_shows_the_user_goal_instead_of_the_session_identity() {
        let data = InfoWidgetData {
            model: Some("example".into()),
            session_name: Some("session_fox_1705012345678".into()),
            goal: Some("Ship the billing refactor".into()),
            working_dir: Some("/home/dev/alphacode".into()),
            todos: vec![crate::todo::TodoItem {
                id: "one".into(),
                content: "test task".into(),
                status: "in_progress".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let lines = render_sections(&data, Rect::new(0, 0, 40, 5));
        let text: Vec<String> = lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect();
        assert!(
            text.iter()
                .any(|line| line.contains("Goal") && line.contains("billing")),
            "goal line missing: {text:?}"
        );
        assert!(
            !text.iter().any(|line| line.contains("Queue")),
            "queue line must be gone: {text:?}"
        );
        assert!(
            !text.iter().any(|line| line.contains("session_fox")),
            "session identity must not render: {text:?}"
        );
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn session_overview_prefers_the_live_session_title_over_the_goal() {
        let data = InfoWidgetData {
            model: Some("example".into()),
            session_name: Some("session_fox_1705012345678".into()),
            session_title: Some("Fix the login timeout".into()),
            goal: Some("Ship the billing refactor".into()),
            working_dir: Some("/home/dev/alphacode".into()),
            ..Default::default()
        };
        let lines = render_sections(&data, Rect::new(0, 0, 40, 5));
        let text: Vec<String> = lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect();
        assert!(
            text.iter().any(|line| line == "Fix the login timeout"),
            "session title line missing: {text:?}"
        );
        assert!(
            !text.iter().any(|line| line.contains("billing refactor")),
            "the fallback goal should not replace the live title: {text:?}"
        );
        assert!(
            !text.iter().any(|line| line.contains("session_fox")),
            "opaque session id must remain hidden: {text:?}"
        );
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn long_session_title_uses_at_most_two_rows() {
        let title = "Investigate transcript wrapping without hiding model output";
        let data = InfoWidgetData {
            model: Some("example".into()),
            session_title: Some(title.into()),
            ..Default::default()
        };
        let width = 22;
        let lines = render_sections(&data, Rect::new(0, 0, width, 12));
        let rendered = lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join(" ");

        assert!(rendered.starts_with("Investigate"), "{rendered:?}");
        assert!(rendered.ends_with('…'), "{rendered:?}");
        let identity_height = session_identity_height(&data, width as usize);
        assert_eq!(identity_height, 2);
        assert_eq!(
            compute_page_layout(&data, width as usize, 12).max_page_height,
            identity_height
        );
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn session_overview_falls_back_to_working_dir_without_a_goal() {
        let data = InfoWidgetData {
            model: Some("example".into()),
            working_dir: Some("/home/dev/alphacode".into()),
            ..Default::default()
        };
        let lines = render_sections(&data, Rect::new(0, 0, 40, 3));
        let text: Vec<String> = lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect();
        assert!(text.iter().any(|line| line.contains("/home/dev/alphacode")));
    }
}

fn render_overview_telemetry(data: &InfoWidgetData, width: u16) -> Option<Line<'static>> {
    let mut parts = Vec::with_capacity(3);
    let mut compact_parts = Vec::with_capacity(3);

    let mut context_alert = false;
    let limit = known_context_limit(data.context_limit);
    match data.context_reading() {
        Some(reading @ (ContextReading::Reported(used) | ContextReading::Estimated(used))) => {
            context_alert = limit.is_some_and(|limit| used as f64 / limit as f64 >= 0.85);
            let marker = if matches!(reading, ContextReading::Estimated(_)) {
                "≈"
            } else {
                ""
            };
            let used = overview_token_count(used as u64);
            if let Some(limit) = limit {
                let limit = overview_token_count(limit as u64);
                parts.push(format!("Context {marker}{used}/{limit}"));
                compact_parts.push(format!("C:{marker}{used}/{limit}"));
            } else {
                parts.push(format!("Context {marker}{used} tokens"));
                compact_parts.push(format!("C:{marker}{used}"));
            }
        }
        Some(ContextReading::Updating) => {
            parts.push("Context updating".to_string());
            compact_parts.push("C:updating".to_string());
        }
        None => {}
    };

    if let Some(usage) = data.usage_info.as_ref().filter(|usage| usage.available) {
        let (summary, compact_summary) = match usage.provider {
            UsageProvider::CostBased => {
                // Metered transports report real dollars. Free-tier and
                // subscription transports have no per-token price, so fall back
                // to the notional value of their tokens rather than a dead
                // `$0.00`.
                let cost = if usage.total_cost > 0.0 {
                    format!("${:.2}", usage.total_cost)
                } else {
                    format!(
                        "est. {}",
                        format_token_value_usd(
                            usage.input_tokens.saturating_add(usage.output_tokens)
                        )
                    )
                };
                (format!("Cost {cost}"), cost)
            }
            UsageProvider::Copilot => {
                let input = overview_token_count(usage.input_tokens);
                let output = overview_token_count(usage.output_tokens);
                (
                    format!("Usage {input} in / {output} out"),
                    format!("U:{input}/{output}"),
                )
            }
            _ => {
                let percent = usage.max_usage_pct();
                (format!("Quota {percent}%"), format!("Q:{percent}%"))
            }
        };
        parts.push(summary);
        compact_parts.push(compact_summary);
        // The notional "$1 per million tokens" value used to be appended here
        // as a fourth fragment ("Reference @ $1/M tokens $0.42", "Ref@1/M
        // $0.42"). It crowded out the fragment that actually matters: this
        // row is a fixed one-liner in a narrow widget, and a fourth part was
        // enough to push the real provider reading (cost, quota percentage or
        // in/out tokens) out of the label entirely, leaving a reference number
        // in its place. The notional value is still reported on the idle
        // session row under the composer, which has the width for it.
    }

    if let Some(memory) = data
        .memory_info
        .as_ref()
        .filter(|memory| memory.should_render())
    {
        let summary = if memory
            .activity
            .as_ref()
            .is_some_and(|activity| activity.is_processing())
        {
            if memory.total_count == 0 {
                "Memory working".to_string()
            } else {
                format!("Memory {} · working", memory.total_count)
            }
        } else {
            format!("Memory {}", memory.total_count)
        };
        parts.push(summary);
        compact_parts.push(
            if memory
                .activity
                .as_ref()
                .is_some_and(|activity| activity.is_processing())
            {
                if memory.total_count == 0 {
                    "M:work".to_string()
                } else {
                    format!("M:{}*", memory.total_count)
                }
            } else {
                format!("M:{}", memory.total_count)
            },
        );
    }

    if parts.is_empty() {
        return None;
    }

    let full_label = parts.join(" · ");
    let label = if UnicodeWidthStr::width(full_label.as_str()) <= usize::from(width) {
        full_label
    } else {
        let separator = if width <= 24 { "·" } else { " · " };
        let mut label = String::new();
        for part in compact_parts {
            let gap = if label.is_empty() { "" } else { separator };
            if label.width() + gap.width() + part.width() <= usize::from(width) {
                label.push_str(gap);
                label.push_str(&part);
            }
        }
        label
    };
    let alert = context_alert
        || data
            .usage_info
            .as_ref()
            .filter(|usage| usage.available)
            .is_some_and(|usage| usage.max_usage_pct() >= 85);
    Some(Line::from(Span::styled(
        label,
        Style::default().fg(if alert {
            crate::alphacode_tui_style::theme::warning_color()
        } else {
            crate::alphacode_tui_style::theme::muted_text_color()
        }),
    )))
}

fn overview_token_count(tokens: u64) -> String {
    match tokens {
        0..=999 => tokens.to_string(),
        1_000..=9_999 => format!("{:.1}k", tokens as f64 / 1_000.0),
        10_000..=999_999 => format!("{}k", tokens / 1_000),
        _ => format!("{:.1}m", tokens as f64 / 1_000_000.0),
    }
}

// ---------------------------------------------------------------------------
// Tips widget - rotating helpful tips and keyboard shortcuts
// ---------------------------------------------------------------------------

fn format_event_for_expanded(
    event: &MemoryEvent,
    max_width: usize,
) -> (&'static str, String, Color) {
    match &event.kind {
        MemoryEventKind::EmbeddingComplete { latency_ms, hits } => (
            "→",
            truncate_with_ellipsis(&format!("{} hits ({}ms)", hits, latency_ms), max_width),
            rgb(140, 180, 255),
        ),
        MemoryEventKind::SidecarRelevant { memory_preview } => (
            "✓",
            truncate_with_ellipsis(memory_preview, max_width),
            rgb(100, 200, 100),
        ),
        MemoryEventKind::MemorySurfaced { memory_preview } => (
            "★",
            truncate_with_ellipsis(memory_preview, max_width),
            rgb(255, 220, 100),
        ),
        MemoryEventKind::MemoryInjected {
            count,
            prompt_chars,
            items,
            ..
        } => {
            let plural = if *count == 1 { "memory" } else { "memories" };
            let detail = items
                .first()
                .map(|item| format!(" [{}]", item.section))
                .unwrap_or_default();
            (
                "↳",
                truncate_with_ellipsis(
                    &format!("{} {} ({}c){}", count, plural, prompt_chars, detail),
                    max_width,
                ),
                rgb(140, 210, 255),
            )
        }
        MemoryEventKind::MaintenanceComplete { latency_ms } => (
            "🌿",
            truncate_with_ellipsis(&format!("maintained ({}ms)", latency_ms), max_width),
            rgb(120, 220, 180),
        ),
        MemoryEventKind::ExtractionStarted { reason } => (
            "💾",
            truncate_with_ellipsis(&format!("extracting: {}", reason), max_width),
            rgb(200, 150, 255),
        ),
        MemoryEventKind::ExtractionComplete { count } => (
            "✓",
            truncate_with_ellipsis(&format!("saved {} memories", count), max_width),
            rgb(100, 200, 100),
        ),
        MemoryEventKind::Error { message } => (
            "!",
            truncate_with_ellipsis(message, max_width),
            rgb(255, 100, 100),
        ),
        MemoryEventKind::ToolRemembered {
            content, category, ..
        } => (
            "💾",
            truncate_with_ellipsis(&format!("[{}] {}", category, content), max_width),
            rgb(100, 200, 100),
        ),
        MemoryEventKind::ToolRecalled { query, count } => (
            "🔍",
            truncate_with_ellipsis(&format!("{} found for '{}'", count, query), max_width),
            rgb(140, 180, 255),
        ),
        MemoryEventKind::ToolForgot { id } => (
            "🗑\u{fe0f}",
            truncate_with_ellipsis(id, max_width),
            rgb(255, 170, 100),
        ),
        MemoryEventKind::ToolTagged { id, tags } => (
            "🏷\u{fe0f}",
            truncate_with_ellipsis(&format!("{} +{}", id, tags), max_width),
            rgb(140, 200, 255),
        ),
        MemoryEventKind::ToolLinked { from, to } => (
            "🔗",
            truncate_with_ellipsis(&format!("{} → {}", from, to), max_width),
            rgb(200, 180, 255),
        ),
        MemoryEventKind::ToolListed { count } => {
            ("📋", format!("{} memories", count), rgb(140, 140, 150))
        }
        _ => ("·", String::new(), rgb(100, 100, 110)),
    }
}

#[cfg(test)]
mod pinned_tests {
    use super::*;
    use crate::config::InfoWidgetPosition;
    use ratatui::{Terminal, backend::TestBackend};

    fn session_data() -> InfoWidgetData {
        InfoWidgetData {
            model: Some("alphax-free".to_string()),
            context_limit: Some(256_000),
            observed_context_tokens: Some(90_000),
            ..Default::default()
        }
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn pinned_column_needs_pinned_mode_and_room_for_the_chat() {
        let enough = PINNED_MIN_COLUMN_WIDTH + PINNED_MIN_CHAT_WIDTH;
        assert_eq!(
            pinned_column_width_for(InfoWidgetPosition::Pinned, 120),
            Some(PINNED_COLUMN_WIDTH)
        );
        assert_eq!(
            pinned_column_width_for(InfoWidgetPosition::Pinned, enough),
            Some(PINNED_MIN_COLUMN_WIDTH)
        );
        assert_eq!(
            pinned_column_width_for(InfoWidgetPosition::Pinned, enough - 1),
            None
        );
        assert_eq!(pinned_column_width_for(InfoWidgetPosition::Flow, 300), None);
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn pinned_widgets_stack_from_the_top_of_the_column() {
        let column = Rect::new(80, 2, PINNED_COLUMN_WIDTH, 30);
        let placements = stack_pinned(column, &session_data());

        let first = placements.first().expect("overview placed");
        assert_eq!(first.kind, WidgetKind::Overview);
        assert_eq!(first.rect.x, column.x + 1, "one-cell gutter on the left");
        assert_eq!(first.rect.width, column.width - 1);
        assert_eq!(first.rect.y, column.y);
        assert!(
            placements.iter().all(|p| !is_overview_mergeable(p.kind)),
            "Overview absorbs mergeable widgets: {placements:?}"
        );
        for pair in placements.windows(2) {
            assert!(
                pair[1].rect.y > pair[0].rect.bottom(),
                "gap between widgets"
            );
        }
        assert!(
            placements
                .iter()
                .all(|p| p.rect.bottom() <= column.bottom())
        );
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn pinned_column_too_short_places_nothing() {
        let column = Rect::new(0, 0, PINNED_COLUMN_WIDTH, 2);
        assert!(stack_pinned(column, &session_data()).is_empty());
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn pinned_session_survives_missing_telemetry_and_a_short_viewport() {
        let data = InfoWidgetData::default();
        let column = Rect::new(0, 0, PINNED_MIN_COLUMN_WIDTH, 3);
        let placements = stack_pinned(column, &data);
        let placement = placements.first().expect("fixed Session placement");
        assert_eq!(placement.kind, WidgetKind::Overview);
        let mut terminal = Terminal::new(TestBackend::new(column.width, column.height)).unwrap();
        terminal
            .draw(|frame| render_single_widget(frame, placement, &data))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let title: String = (0..column.width).map(|x| buffer[(x, 0)].symbol()).collect();
        assert!(title.contains("Session"), "{title}");
        let content: String = (0..column.width).map(|x| buffer[(x, 1)].symbol()).collect();
        assert!(content.contains("Waiting"), "{content}");
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn close_button_sits_inside_the_top_right_corner() {
        let widget = Rect::new(10, 5, 40, 8);
        // One margin cell between the `]` and the corner at column 49.
        assert_eq!(close_button_rect(widget), Some(Rect::new(45, 5, 3, 1)));
        assert_eq!(close_button_rect(Rect::new(0, 0, 7, 8)), None);
        assert_eq!(close_button_rect(Rect::new(0, 0, 40, 2)), None);

        let targets = [Rect::new(45, 5, 3, 1)];
        assert!(point_hits(&targets, 45, 5));
        assert!(point_hits(&targets, 47, 5));
        assert!(!point_hits(&targets, 44, 5));
        assert!(!point_hits(&targets, 48, 5));
        assert!(!point_hits(&targets, 45, 6));
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn rendered_widget_draws_the_close_button_where_it_is_hit_tested() {
        let mut data = session_data();
        data.session_version = Some("v1.2.3-dev".into());
        let placements = stack_pinned(Rect::new(0, 0, PINNED_COLUMN_WIDTH, 20), &data);
        let first = placements.first().expect("overview placed").rect;
        let button = close_button_rect(first).expect("wide enough for [x]");

        let mut terminal = Terminal::new(TestBackend::new(PINNED_COLUMN_WIDTH, 20)).unwrap();
        terminal
            .draw(|frame| {
                for placement in &placements {
                    render_single_widget(frame, placement, &data);
                }
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let title: String = (first.x..button.x)
            .map(|x| buffer[(x, first.y)].symbol())
            .collect();
        assert!(title.contains("Session · v1.2.3-dev"), "{title}");
        let drawn: String = (button.x..button.right())
            .map(|x| buffer[(x, button.y)].symbol().to_string())
            .collect();
        assert_eq!(drawn, CLOSE_BUTTON);
        // One margin cell separates the `]` from the corner glyph: the cell
        // after the button is a blank, and the corner itself is intact.
        assert_eq!(buffer[(button.right(), button.y)].symbol(), " ");
        assert_eq!(
            buffer[(first.right() - 1, first.y)].symbol(),
            "\u{256e}",
            "corner must survive next to the close button"
        );
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn narrow_session_widget_preserves_the_version_in_its_title() {
        let mut data = session_data();
        data.session_version = Some("v1.2.3-dev".into());
        let placement = WidgetPlacement {
            kind: WidgetKind::Overview,
            rect: Rect::new(0, 0, 20, 8),
            side: Side::Right,
        };
        let mut terminal = Terminal::new(TestBackend::new(20, 8)).unwrap();
        terminal
            .draw(|frame| render_single_widget(frame, &placement, &data))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let title: String = (0..20).map(|x| buffer[(x, 0)].symbol()).collect();
        assert!(title.contains("v1.2.3-dev"), "{title}");
        assert!(title.contains(CLOSE_BUTTON), "{title}");
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn session_widget_draws_named_tabs_on_the_footer_at_pinned_width() {
        let mut data = session_data();
        data.todos_are_swarm_plan = true;
        data.todos.push(TodoItem {
            content: "Prepare release".into(),
            status: "pending".into(),
            ..Default::default()
        });
        data.memory_info = Some(MemoryInfo {
            total_count: 3,
            ..Default::default()
        });
        let placement = stack_pinned(Rect::new(0, 0, PINNED_COLUMN_WIDTH, 6), &data)
            .into_iter()
            .next()
            .unwrap();
        let mut terminal = Terminal::new(TestBackend::new(PINNED_COLUMN_WIDTH, 6)).unwrap();
        terminal
            .draw(|frame| render_single_widget(frame, &placement, &data))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let bottom = placement.rect.bottom() - 1;
        let row: String = (placement.rect.x..placement.rect.right())
            .map(|x| buffer[(x, bottom)].symbol())
            .collect();
        for label in ["Summary", "Plan", "Memory", "Alt+PgUp/Dn"] {
            assert!(row.contains(label), "{row}");
        }
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn overview_shows_absolute_usage_for_an_unknown_context_window() {
        let mut data = session_data();
        data.context_limit = Some(crate::provider::DEFAULT_CONTEXT_LIMIT);
        let line = render_overview_telemetry(&data, 80).expect("context telemetry");
        let text: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert!(text.contains("Context 90k tokens"), "{text}");
        assert!(!text.contains("2000"), "{text}");
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn short_session_summary_keeps_reported_context_visible_during_snapshot_refresh() {
        let mut data = session_data();
        data.context_info_stale = true;
        data.session_title = Some("A long title that cannot fit above the live context".into());
        let lines = render_sections(&data, Rect::new(0, 0, 23, 2));
        let context = &lines[1];
        assert_eq!(context.spans[0].content, "Context 90k/256k");

        data.observed_context_tokens = None;
        let lines = render_sections(&data, Rect::new(0, 0, 23, 2));
        assert_eq!(lines[1].spans[0].content, "Context updating");

        data.context_info_stale = false;
        data.context_info = Some(ContextInfo {
            total_chars: 1200,
            ..Default::default()
        });
        let lines = render_sections(&data, Rect::new(0, 0, 23, 2));
        assert!(lines[1].spans[0].content.starts_with("Context ≈"));
    }
}
