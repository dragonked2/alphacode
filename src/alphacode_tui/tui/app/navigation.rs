use super::*;
use crate::alphacode_tui::tui::ui::ScrollbarPress;
use crate::alphacode_tui::tui::ui::input_ui;
use ratatui::layout::Rect;

impl App {
    /// Lines a deliberate (non-flicked) wheel notch advances the chat transcript
    /// and the /resume preview. One line, so fine positioning stays precise;
    /// `scroll_intent_lines` raises it on a fast flick.
    const MOUSE_SCROLL_INTENT_LINES: i16 = 1;
    /// Wheel notch for the fixed panes and overlays (side panel, help,
    /// changelog, model status). Their content is scanned rather than
    /// positioned, so the roomier three-line step is comfortable there, and
    /// velocity scaling would only make them overshoot.
    const MOUSE_SCROLL_OVERLAY_INTENT_LINES: i16 = 3;
    /// Upper bound on lines enqueued per wheel notch after velocity
    /// acceleration. Kept close to the base intent so the boost is only a subtle
    /// nudge on fast flicks rather than a large jump.
    const MOUSE_SCROLL_MAX_INTENT_LINES: i16 = 3;
    /// Maximum accumulated scroll momentum. Slightly above the original so a fast
    /// flick still glides a touch, without long runaway momentum.
    const MOUSE_SCROLL_MAX_QUEUE: i16 = 15;
    /// How long the overscroll status line stays revealed after the last
    /// downward overscroll tick before it rebounds away. Long enough that the
    /// depleting countdown indicator is perceivable and the line reads as a
    /// temporary, pull-to-reveal panel.
    const OVERSCROLL_DWELL: std::time::Duration = std::time::Duration::from_millis(1500);
    /// Maximum pause between downward scroll ticks for them to count as the
    /// same continuous gesture. Overscroll only reveals when a gesture *began*
    /// at the bottom of the transcript, so momentum from a scroll that merely
    /// carries the view into the bottom does not pop the elastic line. Wheel
    /// momentum drains a few lines per redraw tick, so this must comfortably
    /// exceed the idle redraw cadence to avoid splitting one physical flick.
    pub(super) const OVERSCROLL_GESTURE_GAP: std::time::Duration =
        std::time::Duration::from_millis(500);

    fn log_mouse_scroll_trace(
        &self,
        mouse: MouseEvent,
        decision: &str,
        scroll_only: bool,
        before: Option<&MouseScrollTraceState>,
    ) {
        let after = MouseScrollTraceState::capture(self);
        let before_summary = before
            .map(MouseScrollTraceState::summary)
            .unwrap_or_else(|| "unrecorded".to_string());
        let changed = before.is_some_and(|before| before != &after);
        let layout = super::super::ui::last_layout_snapshot();
        let over_messages = layout.as_ref().is_some_and(|layout| {
            super::super::layout_utils::point_in_rect(mouse.column, mouse.row, layout.messages_area)
        });
        let over_diagram = layout
            .as_ref()
            .and_then(|layout| layout.diagram_area)
            .is_some_and(|area| {
                super::super::layout_utils::point_in_rect(mouse.column, mouse.row, area)
            });
        let over_diff = layout
            .as_ref()
            .and_then(|layout| layout.diff_pane_area)
            .is_some_and(|area| {
                super::super::layout_utils::point_in_rect(mouse.column, mouse.row, area)
            });

        crate::logging::event_info(
            "TUI_MOUSE_SCROLL",
            [
                ("kind", format!("{:?}", mouse.kind)),
                ("column", mouse.column.to_string()),
                ("row", mouse.row.to_string()),
                ("modifiers", format!("{:?}", mouse.modifiers)),
                ("decision", decision.to_string()),
                ("scroll_only", scroll_only.to_string()),
                ("changed", changed.to_string()),
                ("over_messages", over_messages.to_string()),
                ("over_diagram", over_diagram.to_string()),
                ("over_diff", over_diff.to_string()),
                (
                    "side_panel_visible",
                    self.side_panel.focused_page().is_some().to_string(),
                ),
                ("before", before_summary),
                ("after", after.summary()),
            ],
        );
    }

    pub(super) const DIAGRAM_PANE_ANIM_DURATION: f32 = 0.15;
}

#[path = "navigation/mouse_input.rs"]
mod mouse_input;
use mouse_input::MouseScrollTraceState;

#[path = "navigation/pane_navigation.rs"]
mod pane_navigation;

#[path = "navigation/chat_scroll.rs"]
mod chat_scroll;
