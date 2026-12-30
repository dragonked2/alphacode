//! `[display]` section of the config: TUI/CLI presentation settings.

use super::{
    DiagramDisplayMode, DiffDisplayMode, InfoWidgetPosition, LatexRenderingMode,
    MarkdownSpacingMode, NativeScrollbarConfig, OverscrollStatusMode, ReasoningDisplayMode,
    default_true,
};
use serde::{Deserialize, Serialize};

/// Display/UI configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DisplayConfig {
    /// How to display file diffs (off/inline/full-inline/pinned/file, default: inline)
    #[serde(deserialize_with = "crate::alphacode_config_types::serde_lenient::lenient_enum")]
    pub diff_mode: DiffDisplayMode,
    /// Legacy: "show_diffs = true/false" maps to diff_mode inline/off
    #[serde(default)]
    pub(crate) show_diffs: Option<bool>,
    /// Queue mode by default - wait until done before sending (default: false)
    pub queue_mode: bool,
    /// Automatically reload the remote server when a newer server binary is detected (default: true)
    pub auto_server_reload: bool,
    /// Capture mouse events (default: true). Enables scroll wheel but disables terminal selection.
    pub mouse_capture: bool,
    /// Enable debug socket for external control (default: false)
    pub debug_socket: bool,
    /// Render emoji in terminal-facing TUI and CLI output (default: true)
    pub emoji: bool,
    /// Center all content (default: false)
    pub centered: bool,
    /// Pin the message composer above the transcript.
    pub composer_at_top: bool,
    /// Show thinking/reasoning content by default (default: false)
    pub show_thinking: bool,
    /// How to display reasoning/thinking content (off/full/current).
    /// When unset, falls back to `show_thinking` (true => full, false => off).
    #[serde(
        default,
        deserialize_with = "crate::alphacode_config_types::serde_lenient::lenient_optional_enum"
    )]
    pub(crate) reasoning_display: Option<ReasoningDisplayMode>,
    /// How to display mermaid diagrams (none/margin/pinned, default: none).
    /// `none` still renders diagrams inline in the transcript via the inline
    /// image pipeline; `margin`/`pinned` add dedicated widget placements.
    #[serde(deserialize_with = "crate::alphacode_config_types::serde_lenient::lenient_enum")]
    pub diagram_mode: DiagramDisplayMode,
    /// Markdown block spacing style (compact/document, default: compact)
    #[serde(deserialize_with = "crate::alphacode_config_types::serde_lenient::lenient_enum")]
    pub markdown_spacing: MarkdownSpacingMode,
    /// LaTeX rendering style (none/unicode/image, default: image)
    #[serde(deserialize_with = "crate::alphacode_config_types::serde_lenient::lenient_enum")]
    pub latex_rendering: LatexRenderingMode,
    /// Pin read images to side pane (default: true)
    pub pin_images: bool,
    /// Legacy setting accepted for compatibility. Live todos now appear in Session.
    #[serde(default)]
    pub pin_todos: bool,
    /// Show the info widget panel when the TUI starts (default: true). The
    /// panel's toggle key and its `[x]` still show/hide it per window.
    #[serde(default = "default_true")]
    pub info_widget: bool,
    /// Where the info widget panel is drawn: "flow" floats in the
    /// transcript's empty margin, "pinned" keeps it in a fixed right column.
    /// Pinned needs a chat area of at least 100 columns and falls back to flow
    /// below that.
    #[serde(deserialize_with = "crate::alphacode_config_types::serde_lenient::lenient_enum")]
    pub info_widget_position: InfoWidgetPosition,
    /// Show a small decorative idle decoration before the first prompt.
    ///
    /// The decoration is intentionally *calm*: a stable wordmark with optional
    /// slow fade-in, not the historical 3D ASCII donut (which redrew ~60 frames
    /// a second of subpixel shading characters and read as fuzzy / glitchy in
    /// many terminals). The historical donut ran at ~60 FPS; the modern default
    /// is a calm wordmark at 20 FPS. Flip this back on with `idle_animation = true` to
    /// restore the 3D donut/orbit-rings animation. Default: false.
    pub idle_animation: bool,
    /// Briefly animate user prompt line when it enters viewport (default: true)
    pub prompt_entry_animation: bool,
    /// Reduce decorative motion in the TUI (default: false). When true, purely
    /// decorative animation (idle decoration, animated redraw cadence) is
    /// disabled; functional spinners still run. The
    /// `ALPHACODE_REDUCED_MOTION` environment variable overrides this, and
    /// `NO_COLOR` also implies reduced motion.
    #[serde(default)]
    pub reduced_motion: bool,
    /// Disable specific animation variants by name (e.g. ["donut", "orbit_rings"])
    pub disabled_animations: Vec<String>,
    /// Wrap long lines in the pinned diff pane (default: true)
    pub diff_line_wrap: bool,
    /// Performance tier override: auto/full/reduced/minimal (default: auto)
    pub performance: String,
    /// FPS for animations (startup, idle donut): 1-120 (default: 20).
    /// Values above 30 are accepted but decorative animations are additionally
    /// capped at 30 FPS at runtime (see `redraw_schedule.rs` for the measured
    /// CPU data behind that cap); functional motion (spinners, streaming
    /// reveal, scroll catch-up) keeps the configured rate.
    ///
    /// Note: The default is 20 FPS. Documentation claiming 60 FPS was incorrect.
    pub animation_fps: u32,
    /// FPS for active redraw (processing, streaming): 1-120 (default: 60)
    pub redraw_fps: u32,
    /// Render swarm/file-activity notifications in a compact single-line form
    /// instead of the full multi-line card with diff preview (default: false)
    pub compact_notifications: bool,
    /// Override the Alt/Option label shown in copy badges. Empty = auto (⌥ on macOS, Alt elsewhere).
    pub copy_badge_alt_label: String,
    /// Show the full alphagrep tool output inline in the transcript instead of
    /// just the one-line summary (default: false).
    #[serde(default)]
    pub show_alphagrep_output: bool,
    /// Show the dimmed technical detail (command, path, args) after the
    /// model-provided intent on tool rows (default: false). When off, rows
    /// that have an intent show only the intent; rows without an intent
    /// always fall back to the technical detail.
    #[serde(default)]
    pub tool_call_details: bool,
    /// Native terminal scrollbar configuration for scrollable panes
    pub native_scrollbars: NativeScrollbarConfig,
    /// Surface occasional "learn this keybinding" nudges when the user keeps
    /// performing an action the slow way (slash command) instead of using its
    /// configured shortcut (default: true). Set false to disable all such hints.
    #[serde(default = "default_true")]
    pub keybinding_hints: bool,
    /// Color theme: "auto" (detect terminal background), "dark", or "light".
    /// Auto queries the terminal's background color (OSC 11) at startup and
    /// adapts alphacode's palette for light backgrounds. Default: auto.
    #[serde(default)]
    pub theme: String,
    /// Built-in theme preset, e.g. `tokyo-night`. Supplies a complete, coherent
    /// base palette so a full theme does not have to be hand-written as 39
    /// `colors` entries. Individual `colors` overrides still win over the
    /// preset. Empty selects the default Royal Gold palette. Run
    /// `/theme` to list the available presets.
    #[serde(default)]
    pub preset: String,
    /// Per-role color overrides, e.g. `user = "#8ab4f8"`. Any TUI color can be
    /// configured: the named roles are substituted directly, and ad hoc shades
    /// used by widgets follow the role they belong to. Run `/colors` to list
    /// roles and `/colors harmony` to score the result.
    #[serde(default)]
    pub colors: std::collections::BTreeMap<String, String>,
    /// Opt-in active sessions manager: pressing Left arrow on an empty input
    /// opens a picker scoped to live (open) sessions, showing which are still
    /// working and which are ready for input (default: false). The `/active`
    /// command works regardless of this setting.
    #[serde(default)]
    pub active_sessions_manager: bool,
    /// Include transcripts discovered from other agent CLIs (Claude Code,
    /// Codex, Pi, OpenCode, Cursor) in the session picker so they can be
    /// resumed or imported (default: true). Set false to show only alphacode's own
    /// sessions (issue #674).
    #[serde(default = "default_true")]
    pub external_sessions: bool,
    /// When to show the overscroll status line below the input
    /// (off/on/overscroll, default: on). "overscroll" is the elastic
    /// reveal when scrolling past the bottom, "on" keeps it always visible.
    #[serde(
        default,
        deserialize_with = "crate::alphacode_config_types::serde_lenient::lenient_enum"
    )]
    pub overscroll_status: OverscrollStatusMode,
    /// Phase 4a: terminal font selection. "mono" (default) uses whatever the
    /// terminal reports; "mono-bold" requests SGR weight 1 on header rows;
    /// "compact" tightens column widths on box-drawing characters; "dyslexic"
    /// points the user at installing OpenDyslexic Mono (the TUI itself cannot
    /// change the host font, but it can note the intent in /font).
    #[serde(default)]
    pub font: String,
    /// Font scale multiplier shared by TUI/GUI (0.8..=2.0, default 1.0).
    /// Named steps (small/large/x-large/huge) resolve through
    /// `alphacode_platform::themes_accessibility::font_scale_for_name`.
    #[serde(default = "default_font_scale")]
    pub font_scale: f64,
    /// Vim modal editing in the composer (normal/insert/visual).
    #[serde(default)]
    pub vim_mode: bool,
}

fn default_font_scale() -> f64 {
    1.0
}
impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            diff_mode: DiffDisplayMode::default(),
            show_diffs: None,
            mouse_capture: true,
            pin_images: true,
            pin_todos: false,
            info_widget: true,
            info_widget_position: InfoWidgetPosition::default(),
            queue_mode: false,
            auto_server_reload: true,
            debug_socket: false,
            emoji: true,
            centered: false,
            composer_at_top: false,
            show_thinking: false,
            reasoning_display: Some(ReasoningDisplayMode::Off),
            diagram_mode: DiagramDisplayMode::default(),
            markdown_spacing: MarkdownSpacingMode::default(),
            latex_rendering: LatexRenderingMode::default(),
            idle_animation: false,
            prompt_entry_animation: true,
            reduced_motion: false,
            disabled_animations: Vec::new(),
            diff_line_wrap: true,
            performance: String::new(),
            animation_fps: 20,
            redraw_fps: 60,
            compact_notifications: false,
            copy_badge_alt_label: String::new(),
            show_alphagrep_output: false,
            // Collapsed by default: tool rows render as one polished summary
            // line, so build logs and file dumps don't flood the transcript.
            // `/tool-call-details on` (or config/display overlay) restores
            // inline bodies for users who want them.
            tool_call_details: false,
            native_scrollbars: NativeScrollbarConfig::default(),
            keybinding_hints: true,
            theme: String::new(),
            // New installations use Royal Gold. Explicitly saved presets and
            // individual color overrides continue to take precedence.
            preset: String::from("royal-gold"),
            colors: std::collections::BTreeMap::new(),
            active_sessions_manager: false,
            external_sessions: true,
            overscroll_status: OverscrollStatusMode::default(),
            font: String::from("mono"),
            font_scale: 1.0,
            vim_mode: false,
        }
    }
}
impl DisplayConfig {
    pub fn apply_legacy_compat(&mut self) {
        if let Some(show) = self.show_diffs.take() {
            self.diff_mode = if show {
                DiffDisplayMode::Inline
            } else {
                DiffDisplayMode::Off
            };
        }
    }

    /// Resolve the effective reasoning display mode. Prefers the explicit
    /// `reasoning_display` field, falling back to the legacy `show_thinking`
    /// boolean (true => Full, false => Off) when unset.
    pub fn reasoning_display(&self) -> ReasoningDisplayMode {
        self.reasoning_display.unwrap_or(if self.show_thinking {
            ReasoningDisplayMode::Full
        } else {
            ReasoningDisplayMode::Off
        })
    }

    /// Whether the user explicitly chose a reasoning display mode, as opposed
    /// to inheriting the legacy `show_thinking` fallback. Front-ends use this
    /// to apply their own default without overriding a deliberate choice.
    pub fn has_explicit_reasoning_display(&self) -> bool {
        self.reasoning_display.is_some()
    }

    /// Set the reasoning display mode and keep `show_thinking` in sync so the
    /// provider request path (which still keys off `show_thinking`) requests
    /// reasoning whenever any display mode is active.
    pub fn set_reasoning_display(&mut self, mode: ReasoningDisplayMode) {
        self.reasoning_display = Some(mode);
        self.show_thinking = !matches!(mode, ReasoningDisplayMode::Off);
    }

    /// Whether reasoning content should be generated/requested at all.
    pub fn reasoning_enabled(&self) -> bool {
        !matches!(self.reasoning_display(), ReasoningDisplayMode::Off)
    }
}

#[cfg(test)]
mod info_widget_config_tests {
    use super::*;

    #[test]
    fn info_widget_options_default_to_shown_and_pinned() {
        let display: DisplayConfig = toml::from_str("").unwrap();
        assert!(display.info_widget);
        assert_eq!(display.info_widget_position, InfoWidgetPosition::Pinned);
    }

    #[test]
    fn info_widget_options_parse_and_unknown_position_falls_back() {
        let display: DisplayConfig =
            toml::from_str("info_widget = false\ninfo_widget_position = \"pinned\"").unwrap();
        assert!(!display.info_widget);
        assert_eq!(display.info_widget_position, InfoWidgetPosition::Pinned);

        let display: DisplayConfig = toml::from_str("info_widget_position = \"sideways\"").unwrap();
        assert_eq!(display.info_widget_position, InfoWidgetPosition::Pinned);

        let display: DisplayConfig = toml::from_str("info_widget_position = \"flow\"").unwrap();
        assert_eq!(display.info_widget_position, InfoWidgetPosition::Flow);
    }

    #[test]
    fn reduced_motion_defaults_off_and_round_trips() {
        assert!(!DisplayConfig::default().reduced_motion);
        let display: DisplayConfig = toml::from_str("").unwrap();
        assert!(!display.reduced_motion);
        let display: DisplayConfig = toml::from_str("reduced_motion = true").unwrap();
        assert!(display.reduced_motion);
        let encoded = toml::to_string(&display).unwrap();
        assert!(encoded.contains("reduced_motion = true"), "{encoded}");
    }

    #[test]
    fn pin_todos_defaults_to_off() {
        // The pinned todo band stays off unless the user opts in with
        // `/todos pin`: the side panel already shows the todo list, so the
        // band must never take transcript space by default.
        assert!(!DisplayConfig::default().pin_todos);
        let display: DisplayConfig = toml::from_str("").unwrap();
        assert!(!display.pin_todos);
        // Opting in still works and round-trips through the same field.
        let display: DisplayConfig = toml::from_str("pin_todos = true").unwrap();
        assert!(display.pin_todos);
    }
}
