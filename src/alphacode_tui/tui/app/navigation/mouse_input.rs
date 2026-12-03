//! Mouse input.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MouseScrollTraceState {
    pub(super) chat_offset: usize,
    pub(super) auto_scroll_paused: bool,
    pub(super) mouse_queue: i16,
    pub(super) mouse_target: Option<MouseScrollTarget>,
    pub(super) diff_offset: usize,
    pub(super) diff_auto_scroll: bool,
    pub(super) diagram_focus: bool,
    pub(super) diagram_x: i32,
    pub(super) diagram_y: i32,
    pub(super) diagram_zoom: u8,
    pub(super) help_scroll: Option<usize>,
    pub(super) changelog_scroll: Option<usize>,
}

impl MouseScrollTraceState {
    pub(super) fn capture(app: &App) -> Self {
        Self {
            chat_offset: app.scroll_offset,
            auto_scroll_paused: app.auto_scroll_paused,
            mouse_queue: app.mouse_scroll_queue,
            mouse_target: app.mouse_scroll_target,
            diff_offset: app.diff_pane_scroll,
            diff_auto_scroll: app.diff_pane_auto_scroll,
            diagram_focus: app.diagram_focus,
            diagram_x: app.diagram_scroll_x,
            diagram_y: app.diagram_scroll_y,
            diagram_zoom: app.diagram_zoom,
            help_scroll: app.help_scroll,
            changelog_scroll: app.changelog_scroll,
        }
    }
}

impl MouseScrollTraceState {
    pub(super) fn summary(&self) -> String {
        format!(
            "chat={} auto={} queue={} target={:?} diff={} diff_auto={} diagram_focus={} diagram=({},{} @ {}%) help={:?} changelog={:?}",
            self.chat_offset,
            self.auto_scroll_paused,
            self.mouse_queue,
            self.mouse_target,
            self.diff_offset,
            self.diff_auto_scroll,
            self.diagram_focus,
            self.diagram_x,
            self.diagram_y,
            self.diagram_zoom,
            self.help_scroll,
            self.changelog_scroll,
        )
    }
}

pub(super) fn tui_mouse_scroll_trace_enabled() -> bool {
    std::env::var_os("ALPHACODE_TUI_SCROLL_TRACE").is_some()
}

pub(super) fn is_mouse_scroll_kind(kind: MouseEventKind) -> bool {
    matches!(
        kind,
        MouseEventKind::ScrollUp
            | MouseEventKind::ScrollDown
            | MouseEventKind::ScrollLeft
            | MouseEventKind::ScrollRight
    )
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn enqueue_mouse_scroll(
        &mut self,
        target: MouseScrollTarget,
        direction: i16,
    ) {
        if direction == 0 {
            return;
        }

        let trace_scroll = tui_mouse_scroll_trace_enabled();
        let before_queue = self.mouse_scroll_queue;
        let before_target = self.mouse_scroll_target;
        if self.mouse_scroll_target != Some(target) {
            self.mouse_scroll_target = Some(target);
            self.mouse_scroll_queue = 0;
        }

        // Velocity-based acceleration: infer how hard the wheel was flicked from
        // the gap since the previous wheel event (the terminal does not report a
        // physical force). Rapid consecutive notches (a fast flick) advance more
        // lines per notch; deliberate single notches stay at the base intent so
        // fine positioning is still precise. Shared by the chat viewport and the
        // /resume preview since both enqueue here.
        let now = Instant::now();
        let multiplier = self
            .last_mouse_scroll
            .map(|last| Self::scroll_acceleration_multiplier(now.saturating_duration_since(last)))
            .unwrap_or(1);
        self.last_mouse_scroll = Some(now);
        // Scroll "power" (velocity scaling) is a transcript-preview concept: a
        // deliberate notch must stay precise there. The fixed panes and overlays
        // are scanned rather than positioned, so they keep the roomier
        // three-line step.
        let intent = match target {
            MouseScrollTarget::Chat | MouseScrollTarget::SessionPickerPreview => {
                Self::scroll_intent_lines(multiplier)
            }
            MouseScrollTarget::SidePane
            | MouseScrollTarget::HelpOverlay
            | MouseScrollTarget::ChangelogOverlay
            | MouseScrollTarget::ModelStatusOverlay => Self::MOUSE_SCROLL_OVERLAY_INTENT_LINES,
        };
        let delta = direction * intent;
        self.mouse_scroll_queue = self
            .mouse_scroll_queue
            .saturating_add(delta)
            .clamp(-Self::MOUSE_SCROLL_MAX_QUEUE, Self::MOUSE_SCROLL_MAX_QUEUE);
        if trace_scroll {
            crate::logging::event_info(
                "TUI_MOUSE_SCROLL_QUEUE",
                [
                    ("target", format!("{:?}", target)),
                    ("direction", direction.to_string()),
                    ("delta", delta.to_string()),
                    ("multiplier", multiplier.to_string()),
                    ("before_queue", before_queue.to_string()),
                    ("before_target", format!("{:?}", before_target)),
                    ("after_queue", self.mouse_scroll_queue.to_string()),
                    ("after_target", format!("{:?}", self.mouse_scroll_target)),
                ],
            );
        }
        self.drain_mouse_scroll_animation(intent.unsigned_abs() as usize);
    }
}

impl App {
    /// Queue an exact row delta supplied by a native terminal integration.
    ///
    /// Unlike a terminal mouse notch, the native host has already converted its
    /// pixel gesture into rows, so applying a wheel notch's intent would amplify
    /// the gesture. Commit one row immediately for responsive feedback and let
    /// subsequent redraw ticks reveal the remaining intermediate rows.
    pub(in crate::alphacode_tui::tui::app) fn enqueue_native_scroll(
        &mut self,
        target: MouseScrollTarget,
        delta: i32,
    ) {
        if delta == 0 {
            return;
        }

        if self.mouse_scroll_target != Some(target) {
            self.mouse_scroll_target = Some(target);
            self.mouse_scroll_queue = 0;
        }

        let delta = delta.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        self.mouse_scroll_queue = self
            .mouse_scroll_queue
            .saturating_add(delta)
            .clamp(-Self::MOUSE_SCROLL_MAX_QUEUE, Self::MOUSE_SCROLL_MAX_QUEUE);
        self.drain_mouse_scroll_animation(1);
    }
}

impl App {
    /// Map the gap between consecutive wheel events to an intent multiplier. A
    /// shorter gap means a faster flick (more "force"), so the wheel covers a
    /// little more ground. The boost is intentionally subtle: at most a modest
    /// bump on rapid flicks, with deliberate notches staying at 1x for precise
    /// positioning.
    pub(in crate::alphacode_tui::tui::app) fn scroll_acceleration_multiplier(
        gap: std::time::Duration,
    ) -> i16 {
        let ms = gap.as_millis();
        if ms <= 20 { 2 } else { 1 }
    }
}

impl App {
    /// Lines enqueued per wheel notch for a given velocity multiplier, capped so
    /// even the hardest flick stays controllable.
    pub(in crate::alphacode_tui::tui::app) fn scroll_intent_lines(multiplier: i16) -> i16 {
        (Self::MOUSE_SCROLL_INTENT_LINES * multiplier).min(Self::MOUSE_SCROLL_MAX_INTENT_LINES)
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn mouse_scroll_drain_amount(&self) -> usize {
        // Gentle ease-out: drain a few lines per frame for a fresh flick,
        // decelerating to one line as the queue empties. Kept close to the
        // original feel so momentum does not glide far. The large-queue rate
        // matters for frame budget: every scroll step asserts the ratatui
        // #2357 full-buffer invalidation, so each drain tick pays a full
        // frame render. Clearing a hard flick in fewer, larger ticks roughly
        // halves the post-flick render tail without changing the 1-line
        // precision of deliberate notches.
        let queued = self.mouse_scroll_queue.unsigned_abs() as usize;

        if queued >= 10 {
            4
        } else if queued >= 3 {
            2
        } else {
            1
        }
    }
}

impl App {
    pub(super) fn drain_mouse_scroll_animation(&mut self, max_steps: usize) {
        let Some(target) = self.mouse_scroll_target else {
            self.mouse_scroll_queue = 0;
            return;
        };
        if self.mouse_scroll_queue == 0 || max_steps == 0 {
            if self.mouse_scroll_queue == 0 {
                self.mouse_scroll_target = None;
            }
            return;
        }

        let direction = self.mouse_scroll_queue.signum();
        let steps = max_steps.min(self.mouse_scroll_queue.unsigned_abs() as usize);
        let before_queue = self.mouse_scroll_queue;
        let before = tui_mouse_scroll_trace_enabled().then(|| MouseScrollTraceState::capture(self));

        for _ in 0..steps {
            if !self.apply_mouse_scroll_step(target, direction) {
                self.mouse_scroll_queue = 0;
                self.mouse_scroll_target = None;
                if let Some(before) = before.as_ref() {
                    crate::logging::event_info(
                        "TUI_MOUSE_SCROLL_DRAIN",
                        [
                            ("target", format!("{:?}", target)),
                            ("direction", direction.to_string()),
                            ("steps", steps.to_string()),
                            ("before_queue", before_queue.to_string()),
                            ("after_queue", self.mouse_scroll_queue.to_string()),
                            ("stopped_early", "true".to_string()),
                            ("before", before.summary()),
                            ("after", MouseScrollTraceState::capture(self).summary()),
                        ],
                    );
                }
                return;
            }
        }

        self.mouse_scroll_queue -= direction * steps as i16;
        if self.mouse_scroll_queue == 0 {
            self.mouse_scroll_target = None;
        }
        if let Some(before) = before.as_ref() {
            crate::logging::event_info(
                "TUI_MOUSE_SCROLL_DRAIN",
                [
                    ("target", format!("{:?}", target)),
                    ("direction", direction.to_string()),
                    ("steps", steps.to_string()),
                    ("before_queue", before_queue.to_string()),
                    ("after_queue", self.mouse_scroll_queue.to_string()),
                    ("stopped_early", "false".to_string()),
                    ("before", before.summary()),
                    ("after", MouseScrollTraceState::capture(self).summary()),
                ],
            );
        }
    }
}

impl App {
    pub(super) fn apply_mouse_scroll_step(
        &mut self,
        target: MouseScrollTarget,
        direction: i16,
    ) -> bool {
        match target {
            MouseScrollTarget::Chat => {
                if direction < 0 {
                    self.scroll_up(1)
                } else {
                    self.scroll_down(1)
                }
            }
            MouseScrollTarget::SidePane => {
                self.side_pane_scroll_by(if direction < 0 { -1 } else { 1 })
            }
            MouseScrollTarget::HelpOverlay => {
                let Some(current) = self.help_scroll else {
                    return false;
                };
                self.help_scroll = Some(if direction < 0 {
                    current.saturating_sub(1)
                } else {
                    current.saturating_add(1)
                });
                true
            }
            MouseScrollTarget::ChangelogOverlay => {
                let Some(current) = self.changelog_scroll else {
                    return false;
                };
                self.changelog_scroll = Some(if direction < 0 {
                    current.saturating_sub(1)
                } else {
                    current.saturating_add(1)
                });
                true
            }
            MouseScrollTarget::ModelStatusOverlay => {
                let Some(current) = self.model_status_scroll else {
                    return false;
                };
                self.model_status_scroll = Some(if direction < 0 {
                    current.saturating_sub(1)
                } else {
                    current.saturating_add(1)
                });
                true
            }
            MouseScrollTarget::SessionPickerPreview => {
                let Some(picker_cell) = self.session_picker_overlay.as_ref() else {
                    return false;
                };
                picker_cell
                    .borrow_mut()
                    .apply_preview_scroll_step(direction)
            }
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn progress_mouse_scroll_animation(&mut self) {
        self.drain_mouse_scroll_animation(self.mouse_scroll_drain_amount());
    }
}

impl App {
    /// Returns true if this was a scroll-only event (safe to defer redraw during streaming)
    pub(in crate::alphacode_tui::tui::app) fn handle_mouse_event(
        &mut self,
        mouse: MouseEvent,
    ) -> bool {
        let trace_scroll = tui_mouse_scroll_trace_enabled() && is_mouse_scroll_kind(mouse.kind);
        let trace_before = trace_scroll.then(|| MouseScrollTraceState::capture(self));
        macro_rules! finish_mouse_event {
            ($scroll_only:expr, $decision:expr) => {{
                let scroll_only = $scroll_only;
                if trace_scroll {
                    self.log_mouse_scroll_trace(
                        mouse,
                        $decision,
                        scroll_only,
                        trace_before.as_ref(),
                    );
                }
                return scroll_only;
            }};
        }

        if self.changelog_scroll.is_some() {
            match mouse.kind {
                MouseEventKind::ScrollUp => {
                    self.enqueue_mouse_scroll(MouseScrollTarget::ChangelogOverlay, -1);
                    finish_mouse_event!(true, "changelog_overlay_scroll_up");
                }
                MouseEventKind::ScrollDown => {
                    self.enqueue_mouse_scroll(MouseScrollTarget::ChangelogOverlay, 1);
                    finish_mouse_event!(true, "changelog_overlay_scroll_down");
                }
                _ => {
                    // Let the shared copy-selection machinery handle press/drag/
                    // release so text in the overlay can be selected and copied,
                    // just like the chat viewport. Mouse capture otherwise blocks
                    // native terminal selection here.
                    if let Some(scroll_only) = self.handle_copy_selection_mouse(mouse) {
                        finish_mouse_event!(scroll_only, "changelog_overlay_copy_selection");
                    }
                    finish_mouse_event!(false, "changelog_overlay_non_scroll");
                }
            }
        }

        if self.help_scroll.is_some() {
            match mouse.kind {
                MouseEventKind::ScrollUp => {
                    self.enqueue_mouse_scroll(MouseScrollTarget::HelpOverlay, -1);
                    finish_mouse_event!(true, "help_overlay_scroll_up");
                }
                MouseEventKind::ScrollDown => {
                    self.enqueue_mouse_scroll(MouseScrollTarget::HelpOverlay, 1);
                    finish_mouse_event!(true, "help_overlay_scroll_down");
                }
                _ => finish_mouse_event!(false, "help_overlay_non_scroll"),
            }
        }

        if self.model_status_scroll.is_some() {
            match mouse.kind {
                MouseEventKind::ScrollUp => {
                    self.enqueue_mouse_scroll(MouseScrollTarget::ModelStatusOverlay, -1);
                    finish_mouse_event!(true, "model_status_overlay_scroll_up");
                }
                MouseEventKind::ScrollDown => {
                    self.enqueue_mouse_scroll(MouseScrollTarget::ModelStatusOverlay, 1);
                    finish_mouse_event!(true, "model_status_overlay_scroll_down");
                }
                _ => finish_mouse_event!(false, "model_status_overlay_non_scroll"),
            }
        }

        if self.config_overlay.is_some() {
            // The settings overlay is modal, so the transcript underneath must
            // not scroll or receive clicks while it is up. The wheel steps the
            // setting list, which is what the user is actually pointing at.
            match mouse.kind {
                MouseEventKind::ScrollUp => {
                    self.handle_config_overlay_key(KeyCode::Up);
                    finish_mouse_event!(false, "config_overlay_step_up");
                }
                MouseEventKind::ScrollDown => {
                    self.handle_config_overlay_key(KeyCode::Down);
                    finish_mouse_event!(false, "config_overlay_step_down");
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    // A click outside the box dismisses it, matching every other
                    // overlay and giving the mouse an exit it otherwise lacks.
                    if !self.mouse_over_config_overlay(mouse) {
                        self.config_overlay = None;
                    }
                    finish_mouse_event!(false, "config_overlay_click");
                }
                _ => finish_mouse_event!(false, "config_overlay_other"),
            }
        }

        if let Some(ref picker_cell) = self.session_picker_overlay {
            // Route wheel events over the preview pane through the shared
            // scroll-momentum queue so the picker scrolls with the same smooth
            // easing as the main chat viewport. List-pane wheels step the
            // (discrete) selection immediately; other mouse events are ignored.
            let direction = match mouse.kind {
                MouseEventKind::ScrollUp => Some(-1i16),
                MouseEventKind::ScrollDown => Some(1i16),
                _ => None,
            };
            if let Some(direction) = direction {
                let (over_preview, over_list) = {
                    let picker = picker_cell.borrow();
                    (
                        picker.mouse_over_preview(mouse.column, mouse.row),
                        picker.mouse_over_list(mouse.column, mouse.row),
                    )
                };
                if over_preview {
                    self.enqueue_mouse_scroll(MouseScrollTarget::SessionPickerPreview, direction);
                    finish_mouse_event!(true, "session_picker_preview_scroll");
                } else if over_list {
                    picker_cell.borrow_mut().step_list_selection(direction);
                    finish_mouse_event!(false, "session_picker_list_step");
                }
            }
            finish_mouse_event!(false, "session_picker_overlay");
        }
        if let Some(ref picker_cell) = self.login_picker_overlay {
            picker_cell.borrow_mut().handle_overlay_mouse(mouse);
            finish_mouse_event!(false, "login_picker_overlay");
        }
        if let Some(ref picker_cell) = self.account_picker_overlay {
            picker_cell.borrow_mut().handle_overlay_mouse(mouse);
            finish_mouse_event!(false, "account_picker_overlay");
        }
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && !self.transcript_search_is_open()
            && self.prompt_history_search.is_none()
        {
            if super::super::super::ui::latest_reply_control_at(mouse.column, mouse.row) {
                self.jump_to_latest_reply();
                finish_mouse_event!(false, "latest_reply_click");
            }
            if super::super::super::info_widget::select_overview_tab_at(mouse.column, mouse.row) {
                self.request_full_repaint();
                finish_mouse_event!(false, "overview_tab_click");
            }
        }
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && super::super::super::info_widget::close_button_hit(mouse.column, mouse.row)
        {
            // Same as the toggle key: hides every info widget for this window.
            super::super::super::info_widget::set_enabled(false);
            self.set_status_notice("Info widget: OFF");
            finish_mouse_event!(false, "info_widget_close");
        }
        self.normalize_diagram_state();
        let diagram_available = self.diagram_available();
        let layout = super::super::super::ui::last_layout_snapshot();
        let mut over_diagram = false;
        let mut over_diff_pane = false;
        let mut on_diagram_border = false;
        let mut input_area: Option<Rect> = None;
        let mut current_messages_area: Option<Rect> = None;
        let mut current_diagram_area: Option<Rect> = None;
        let mut terminal_width: u16 = 0;
        let mut terminal_height: u16 = 0;
        if let Some(layout) = layout {
            current_messages_area = Some(layout.messages_area);
            current_diagram_area = layout.diagram_area;
            input_area = layout.input_area;
            terminal_width =
                layout.messages_area.width + layout.diagram_area.map(|a| a.width).unwrap_or(0);
            terminal_height =
                layout.messages_area.height + layout.diagram_area.map(|a| a.height).unwrap_or(0);
            if let Some(diagram_area) = layout.diagram_area {
                over_diagram = super::super::super::layout_utils::point_in_rect(
                    mouse.column,
                    mouse.row,
                    diagram_area,
                );
                let is_side = matches!(
                    self.diagram_pane_position,
                    crate::config::DiagramPanePosition::Side
                );
                if is_side {
                    let border_x = diagram_area.x;
                    on_diagram_border = mouse.column >= border_x.saturating_sub(1)
                        && mouse.column <= border_x.saturating_add(1);
                } else {
                    let border_y = diagram_area.y.saturating_add(diagram_area.height);
                    on_diagram_border = mouse.row >= border_y.saturating_sub(1)
                        && mouse.row <= border_y.saturating_add(1);
                }
            }
            if let Some(diff_area) = layout.diff_pane_area {
                over_diff_pane = super::super::super::layout_utils::point_in_rect(
                    mouse.column,
                    mouse.row,
                    diff_area,
                );
            }
            if diagram_available && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
                if on_diagram_border {
                    self.diagram_pane_dragging = true;
                } else if over_diagram {
                    self.set_diagram_focus(true);
                } else {
                    self.set_diagram_focus(false);
                }
            }
        }

        let clicked_main_chat = matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && !over_diff_pane
            && !over_diagram
            && !on_diagram_border;
        if clicked_main_chat {
            self.set_diff_pane_focus(false);
        }

        // A left press in the composer moves the caret first (native text-field
        // behavior), then falls through so the shared copy-selection machinery
        // can arm a drag anchor: click repositions the cursor, drag selects the
        // text being typed (issue #430).
        let clicked_input_cursor = if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
        {
            input_area.and_then(|area| {
                input_ui::input_cursor_pos_from_screen(
                    self,
                    area,
                    input_ui::next_input_prompt_number(self),
                    mouse.column,
                    mouse.row,
                )
            })
        } else {
            None
        };
        if let Some(cursor_pos) = clicked_input_cursor {
            self.cursor_pos = cursor_pos.min(self.input.len());
            // Clicking re-anchors the keyboard selection at the caret, so a
            // following `Shift+Arrow` extends from where the user clicked
            // instead of from wherever the caret used to be.
            self.set_input_selection_anchor(self.cursor_pos);
            self.reset_tab_completion();
        }

        if let Some(reason) = self.handle_chat_scrollbar_mouse(mouse) {
            finish_mouse_event!(true, reason);
        }

        if let Some(scroll_only) = self.handle_copy_selection_mouse(mouse) {
            finish_mouse_event!(scroll_only, "copy_selection");
        }

        if clicked_input_cursor.is_some() {
            finish_mouse_event!(false, "input_cursor_click");
        }

        if self.diagram_pane_dragging {
            match mouse.kind {
                MouseEventKind::Drag(MouseButton::Left) => {
                    if diagram_available {
                        self.diagram_pane_anim_start = None;
                        let is_side = matches!(
                            self.diagram_pane_position,
                            crate::config::DiagramPanePosition::Side
                        );
                        let new_ratio = if is_side {
                            if let (Some(messages_area), Some(diagram_area)) =
                                (current_messages_area, current_diagram_area)
                            {
                                let right_edge = diagram_area.x.saturating_add(diagram_area.width);
                                let total_width = right_edge.saturating_sub(messages_area.x);
                                let desired_width = right_edge.saturating_sub(mouse.column);
                                if desired_width == diagram_area.width || total_width == 0 {
                                    self.diagram_pane_ratio_target
                                } else {
                                    ((desired_width as u32 * 100) / total_width as u32) as u8
                                }
                            } else if terminal_width > 0 {
                                ((terminal_width.saturating_sub(mouse.column)) as u32 * 100
                                    / terminal_width as u32) as u8
                            } else {
                                self.diagram_pane_ratio_target
                            }
                        } else if !is_side && terminal_height > 0 {
                            (mouse.row as u32 * 100 / terminal_height as u32) as u8
                        } else {
                            self.diagram_pane_ratio_target
                        };
                        self.set_diagram_pane_ratio_immediate(new_ratio);
                    }
                }
                MouseEventKind::Up(MouseButton::Left) => {
                    self.diagram_pane_dragging = false;
                }
                _ => {}
            }
            finish_mouse_event!(false, "diagram_dragging");
        }

        let mut handled_scroll = false;
        let mut immediate_redraw = false;
        if diagram_available
            && over_diagram
            && matches!(
                mouse.kind,
                MouseEventKind::ScrollUp
                    | MouseEventKind::ScrollDown
                    | MouseEventKind::ScrollLeft
                    | MouseEventKind::ScrollRight
            )
        {
            if mouse.modifiers.contains(KeyModifiers::CONTROL) {
                match mouse.kind {
                    MouseEventKind::ScrollUp => self.adjust_diagram_zoom(10),
                    MouseEventKind::ScrollDown => self.adjust_diagram_zoom(-10),
                    _ => {}
                }
                self.set_diagram_focus(true);
                handled_scroll = true;
            } else if self.diagram_focus {
                match mouse.kind {
                    MouseEventKind::ScrollUp => self.pan_diagram(0, -1),
                    MouseEventKind::ScrollDown => self.pan_diagram(0, 1),
                    MouseEventKind::ScrollLeft => self.pan_diagram(-1, 0),
                    MouseEventKind::ScrollRight => self.pan_diagram(1, 0),
                    _ => {}
                }
                handled_scroll = true;
            }
        }

        if !handled_scroll
            && over_diff_pane
            && self.diff_pane_visible()
            && matches!(
                mouse.kind,
                MouseEventKind::ScrollUp
                    | MouseEventKind::ScrollDown
                    | MouseEventKind::ScrollLeft
                    | MouseEventKind::ScrollRight
            )
        {
            // Keep hover-scroll focus behavior for the shared right pane so users can keep typing
            // in chat while inspecting pinned content. But when the side panel is visible, redraw
            // immediately so scroll/pan feels responsive instead of waiting for the next tick.
            let side_panel_visible = self.side_panel.focused_page().is_some();
            if side_panel_visible && mouse.modifiers.contains(KeyModifiers::CONTROL) {
                match mouse.kind {
                    MouseEventKind::ScrollUp => self.adjust_side_panel_image_zoom(10),
                    MouseEventKind::ScrollDown => self.adjust_side_panel_image_zoom(-10),
                    _ => {}
                }
            } else {
                match mouse.kind {
                    MouseEventKind::ScrollUp => {
                        self.enqueue_mouse_scroll(MouseScrollTarget::SidePane, -1);
                    }
                    MouseEventKind::ScrollDown => {
                        self.enqueue_mouse_scroll(MouseScrollTarget::SidePane, 1);
                    }
                    MouseEventKind::ScrollLeft if self.side_panel.focused_page().is_some() => {
                        self.pan_diff_pane_x(-1);
                    }
                    MouseEventKind::ScrollRight if self.side_panel.focused_page().is_some() => {
                        self.pan_diff_pane_x(1);
                    }
                    _ => {}
                }
            }
            immediate_redraw = side_panel_visible;
            handled_scroll = true;
        }

        if handled_scroll {
            finish_mouse_event!(!immediate_redraw, "pane_or_focused_diagram_scroll");
        }

        if matches!(mouse.kind, MouseEventKind::Up(MouseButton::Left))
            && self.try_cycle_image_expand_at(mouse.column, mouse.row)
        {
            finish_mouse_event!(false, "cycle_image_expand");
        }

        if matches!(mouse.kind, MouseEventKind::Up(MouseButton::Left))
            && self.try_toggle_swarm_expand_at(mouse.column, mouse.row)
        {
            finish_mouse_event!(false, "toggle_swarm_expand");
        }

        if matches!(mouse.kind, MouseEventKind::Up(MouseButton::Left))
            && self.try_open_link_at(mouse.column, mouse.row)
        {
            finish_mouse_event!(false, "open_link");
        }

        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.enqueue_mouse_scroll(MouseScrollTarget::Chat, -1);
                finish_mouse_event!(false, "chat_scroll_up");
            }
            MouseEventKind::ScrollDown => {
                self.enqueue_mouse_scroll(MouseScrollTarget::Chat, 1);
                finish_mouse_event!(false, "chat_scroll_down");
            }
            _ => {
                finish_mouse_event!(false, "unhandled_non_scroll");
            }
        }
    }
}
