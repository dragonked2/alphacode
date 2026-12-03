//! Pane navigation.
use super::*;

impl App {
    pub(super) fn current_visible_diagram_hash(&self) -> Option<u64> {
        if self.diagram_mode != crate::config::DiagramDisplayMode::Pinned
            || !self.diagram_pane_enabled
        {
            return None;
        }
        if self.side_panel.focused_page().is_some()
            && self.diagram_pane_position == crate::config::DiagramPanePosition::Side
        {
            return None;
        }
        let diagrams = crate::alphacode_tui::tui::mermaid::get_active_diagrams();
        diagrams
            .get(self.diagram_index.min(diagrams.len().saturating_sub(1)))
            .map(|diagram| diagram.hash)
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn reset_diagram_view_to_fit(&mut self) {
        self.diagram_scroll_x = 0;
        self.diagram_scroll_y = 0;
        self.diagram_zoom = 100;
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn sync_diagram_fit_context(&mut self) {
        let current_hash = self.current_visible_diagram_hash();
        if current_hash != self.last_visible_diagram_hash {
            self.reset_diagram_view_to_fit();
            self.last_visible_diagram_hash = current_hash;
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn handle_diagram_geometry_change(&mut self) {
        self.reset_diagram_view_to_fit();
        if self.side_panel.focused_page().is_some() {
            self.diff_pane_scroll_x = 0;
        }
        crate::alphacode_tui::tui::mermaid::clear_image_state();
        crate::alphacode_tui::tui::clear_side_panel_render_caches();
        self.last_visible_diagram_hash = self.current_visible_diagram_hash();
    }
}

impl App {
    /// If a left-click landed on an inline image's `expand` badge or on the
    /// rendered image itself, cycle that image's size and return `true`.
    /// Returns `false` (so the click can fall through to link/selection
    /// handling) when neither was hit.
    pub(in crate::alphacode_tui::tui::app) fn try_cycle_image_expand_at(
        &mut self,
        column: u16,
        row: u16,
    ) -> bool {
        let centered = self.centered;
        let Some(image_id) = super::super::super::ui::inline_image_expand_target_from_screen(
            column, row,
        )
        .or_else(|| {
            super::super::super::ui::inline_image_body_target_from_screen(column, row, centered)
        }) else {
            return false;
        };
        self.cycle_image_expand(image_id);
        true
    }
}

impl App {
    /// If a left-click landed on a swarm notification's `▸ expand` /
    /// `▾ collapse` badge, toggle that notification between its tldr line and
    /// its full body. Returns `false` when the click was elsewhere.
    pub(in crate::alphacode_tui::tui::app) fn try_toggle_swarm_expand_at(
        &mut self,
        column: u16,
        row: u16,
    ) -> bool {
        let Some(msg_idx) = super::super::super::ui::swarm_expand_target_from_screen(column, row)
        else {
            return false;
        };
        self.toggle_swarm_message_expand(msg_idx)
    }
}

impl App {
    /// Toggle the collapsed/expanded state of the swarm notification at
    /// transcript index `msg_idx`. Returns `true` when the message was a
    /// collapsible swarm card and its state changed.
    pub(in crate::alphacode_tui::tui::app) fn toggle_swarm_message_expand(
        &mut self,
        msg_idx: usize,
    ) -> bool {
        let Some(message) = self.display_messages.get(msg_idx) else {
            return false;
        };
        if message.role != "swarm" {
            return false;
        }
        let Some(toggled) =
            crate::alphacode_tui_messages::toggle_collapsible_swarm_content(&message.content)
        else {
            return false;
        };
        let expanded = crate::alphacode_tui_messages::parse_collapsible_swarm_content(&toggled)
            .map(|parsed| parsed.expanded)
            .unwrap_or(false);
        if !self.replace_display_message_content(msg_idx, toggled) {
            return false;
        }
        self.set_status_notice(if expanded {
            "Swarm message expanded"
        } else {
            "Swarm message collapsed"
        });
        true
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn try_open_link_at(
        &mut self,
        column: u16,
        row: u16,
    ) -> bool {
        self.try_open_link_at_with(column, row, |url| {
            super::super::helpers::open_path_or_url_detached(url)
        })
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn try_open_link_at_with<F, E>(
        &mut self,
        column: u16,
        row: u16,
        mut open_url: F,
    ) -> bool
    where
        F: FnMut(&str) -> Result<(), E>,
        E: std::fmt::Display,
    {
        let Some(url) = super::super::super::ui::link_target_from_screen(column, row) else {
            return false;
        };

        match open_url(&url) {
            Ok(()) => self.set_status_notice(format!("Opened link: {}", url)),
            Err(e) => self.set_status_notice(format!("Failed to open link: {}", e)),
        }
        true
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn diagram_available(&self) -> bool {
        self.diagram_mode == crate::config::DiagramDisplayMode::Pinned
            && self.diagram_pane_enabled
            && crate::alphacode_tui_mermaid::visible_diagram_count() != 0
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn normalize_diagram_state(&mut self) {
        if self.diagram_mode != crate::config::DiagramDisplayMode::Pinned {
            self.diagram_focus = false;
            self.diagram_index = 0;
            self.diagram_scroll_x = 0;
            self.diagram_scroll_y = 0;
            self.last_visible_diagram_hash = None;
            return;
        }
        if !self.diagram_pane_enabled {
            self.diagram_focus = false;
        }

        let diagram_count = crate::alphacode_tui_mermaid::visible_diagram_count();
        if diagram_count == 0 {
            self.diagram_focus = false;
            self.diagram_index = 0;
            self.diagram_scroll_x = 0;
            self.diagram_scroll_y = 0;
            self.last_visible_diagram_hash = None;
            return;
        }

        if self.diagram_index >= diagram_count {
            self.diagram_index = 0;
            self.diagram_scroll_x = 0;
            self.diagram_scroll_y = 0;
        }

        self.last_visible_diagram_hash = self.current_visible_diagram_hash();
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn set_diagram_focus(&mut self, focus: bool) {
        if self.diagram_focus == focus {
            return;
        }
        self.diagram_focus = focus;
        self.diff_pane_focus = false;
        if focus {
            self.set_status_notice("Focus: diagram (hjkl pan, [/] zoom, +/- resize)");
        } else {
            self.set_status_notice("Focus: chat");
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn diff_pane_visible(&self) -> bool {
        self.diff_mode.has_side_pane() || self.side_panel.focused_page().is_some()
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn set_diff_pane_focus(&mut self, focus: bool) {
        if self.diff_pane_focus == focus {
            return;
        }
        self.diff_pane_focus = focus;
        self.diagram_focus = false;
        if focus {
            if self.side_panel.focused_page_id.as_deref()
                == Some(super::super::split_view::SPLIT_VIEW_PAGE_ID)
            {
                self.set_status_notice(
                    "Focus: split view (j/k scroll, Esc to return, Ctrl+H back to chat)",
                );
            } else if self.side_panel.focused_page().is_some() {
                self.set_status_notice(
                    "Focus: side pane (j/k scroll, h/l pan diagrams, Esc to return)",
                );
            } else {
                self.set_status_notice("Focus: side pane (j/k scroll, Esc to return)");
            }
        } else {
            self.set_status_notice("Focus: chat");
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn pan_diff_pane_x(&mut self, dx: i32) {
        self.diff_pane_scroll_x = self
            .diff_pane_scroll_x
            .saturating_add(dx)
            .clamp(-4096, 4096);
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn adjust_side_panel_image_zoom(
        &mut self,
        delta_percent: i16,
    ) {
        let current = self.side_panel_image_zoom_percent as i16;
        let next = current.saturating_add(delta_percent).clamp(25, 250) as u8;
        if next == self.side_panel_image_zoom_percent {
            return;
        }
        self.side_panel_image_zoom_percent = next;
        self.diff_pane_scroll_x = 0;
        crate::alphacode_tui::tui::clear_side_panel_render_caches();
        crate::alphacode_tui::tui::mermaid::clear_image_state();
        self.set_status_notice(format!("Side image zoom: {}%", next));
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn reset_side_panel_image_zoom(&mut self) {
        if self.side_panel_image_zoom_percent == 100 {
            return;
        }
        self.side_panel_image_zoom_percent = 100;
        self.diff_pane_scroll_x = 0;
        crate::alphacode_tui::tui::clear_side_panel_render_caches();
        crate::alphacode_tui::tui::mermaid::clear_image_state();
        self.set_status_notice("Side image zoom: fit".to_string());
    }
}

impl App {
    pub(super) fn restore_chat_focus_if_pane_is_hidden(&mut self) {
        if let Some(layout) = super::super::super::ui::last_layout_snapshot() {
            if self.diff_pane_focus && layout.diff_pane_area.is_none() {
                self.set_diff_pane_focus(false);
            }
            if self.diagram_focus && layout.diagram_area.is_none() {
                self.set_diagram_focus(false);
            }
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn handle_diff_pane_focus_key(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
    ) -> bool {
        self.restore_chat_focus_if_pane_is_hidden();
        if !self.diff_pane_focus || modifiers.contains(KeyModifiers::CONTROL) {
            return false;
        }

        let line_amount = self.side_pane_line_scroll_amount();
        let page_amount = self.side_pane_page_scroll_amount();

        match code {
            KeyCode::Char('j') | KeyCode::Down => {
                self.side_pane_scroll_by(line_amount as isize);
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.side_pane_scroll_by(-(line_amount as isize));
            }
            KeyCode::Char('d') | KeyCode::PageDown => {
                self.side_pane_scroll_by(page_amount as isize);
            }
            KeyCode::Char('u') | KeyCode::PageUp => {
                self.side_pane_scroll_by(-(page_amount as isize));
            }
            KeyCode::Char('g') | KeyCode::Home => {
                self.diff_pane_scroll = 0;
                self.diff_pane_auto_scroll = false;
            }
            KeyCode::Char('G') | KeyCode::End => {
                self.diff_pane_scroll = usize::MAX;
                self.diff_pane_auto_scroll = true;
            }
            KeyCode::Tab if self.side_panel.focused_page().is_some() => {
                self.focus_adjacent_side_panel_page(1);
            }
            KeyCode::BackTab if self.side_panel.focused_page().is_some() => {
                self.focus_adjacent_side_panel_page(-1);
            }
            KeyCode::Char('h') | KeyCode::Left if self.side_panel.focused_page().is_some() => {
                self.pan_diff_pane_x(-4);
            }
            KeyCode::Char('l') | KeyCode::Right if self.side_panel.focused_page().is_some() => {
                self.pan_diff_pane_x(4);
            }
            KeyCode::Char('+') | KeyCode::Char('=') if self.side_panel.focused_page().is_some() => {
                self.adjust_side_panel_image_zoom(10);
            }
            KeyCode::Char('-') if self.side_panel.focused_page().is_some() => {
                self.adjust_side_panel_image_zoom(-10);
            }
            KeyCode::Char('0') if self.side_panel.focused_page().is_some() => {
                self.reset_side_panel_image_zoom();
            }
            KeyCode::Esc => {
                self.set_diff_pane_focus(false);
            }
            _ => {}
        }

        true
    }
}

impl App {
    pub(super) fn focus_adjacent_side_panel_page(&mut self, delta: isize) {
        let page_count = self.side_panel.pages.len();
        if page_count < 2 {
            return;
        }

        let current_index = self
            .side_panel
            .focused_page_id
            .as_deref()
            .and_then(|focused_id| {
                self.side_panel
                    .pages
                    .iter()
                    .position(|page| page.id == focused_id)
            })
            .unwrap_or(0);
        let next_index = (current_index as isize + delta).rem_euclid(page_count as isize) as usize;

        let next_id = self.side_panel.pages[next_index].id.clone();
        self.side_panel.focused_page_id = Some(next_id.clone());
        self.last_side_panel_focus_id = Some(next_id);
        self.diff_pane_scroll = 0;
        self.diff_pane_auto_scroll = true;
        crate::alphacode_tui::tui::clear_side_panel_render_caches();
    }
}

impl App {
    pub(super) fn side_pane_has_visual_images(&self) -> bool {
        if self.side_panel_user_hidden {
            return false;
        }
        self.side_pane_has_visual_images_ignoring_user_hidden()
    }
}

impl App {
    pub(super) fn side_pane_has_visual_images_ignoring_user_hidden(&self) -> bool {
        // Images now render inline in the transcript flow, not in the side
        // panel, so they no longer drive the side-panel visibility heuristics.
        false
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn update_pinned_images_auto_hide(&mut self) -> bool {
        // Images render inline in the transcript now, so there is no longer a
        // pinned-image side panel to auto-reveal or auto-hide.
        self.pinned_images_auto_hide_deadline = None;
        self.pinned_images_seen_count = 0;
        false
    }
}

impl App {
    pub(super) fn side_pane_line_scroll_amount(&self) -> usize {
        if self.side_pane_has_visual_images() {
            1
        } else {
            3
        }
    }
}

impl App {
    pub(super) fn side_pane_page_scroll_amount(&self) -> usize {
        if self.side_pane_has_visual_images() {
            8
        } else {
            20
        }
    }
}

impl App {
    /// Scroll the shared right side pane by `delta` lines (negative = up).
    ///
    /// All side-pane scroll paths (keyboard, mouse wheel, native scrollbar)
    /// funnel through here so they share the same semantics:
    /// - a stored `usize::MAX` (follow-bottom) offset is first resolved to the
    ///   renderer's last effective scroll so relative motion works from the
    ///   position actually on screen, and
    /// - downward motion clamps to the renderer's last known max scroll so the
    ///   offset cannot accumulate invisible "phantom" overscroll that would
    ///   have to be unwound before upward scrolling moves the view again.
    ///
    /// Returns `true` if the stored offset changed.
    pub(in crate::alphacode_tui::tui::app) fn side_pane_scroll_by(&mut self, delta: isize) -> bool {
        let rendered_max = super::super::super::ui::last_diff_pane_max_scroll();
        // A rendered frame exists when the pane reported any content lines,
        // even if everything fits (max scroll 0).
        let has_rendered_frame =
            rendered_max > 0 || super::super::super::ui::pinned_pane_total_lines() > 0;
        let stored = self.diff_pane_scroll;
        let mut current = if stored == usize::MAX {
            super::super::super::ui::last_diff_pane_effective_scroll()
        } else {
            stored
        };
        if has_rendered_frame {
            // Drop any phantom offset beyond the rendered extent (content may
            // have shrunk since the offset was stored) so motion is applied to
            // the position actually on screen.
            current = current.min(rendered_max);
        }
        let next = if delta < 0 {
            current.saturating_sub(delta.unsigned_abs())
        } else if has_rendered_frame {
            current
                .saturating_add(delta.unsigned_abs())
                .min(rendered_max)
        } else {
            // No frame rendered yet: allow the motion and let the renderer
            // clamp on the next draw.
            current.saturating_add(delta.unsigned_abs())
        };
        self.diff_pane_scroll = next;
        self.diff_pane_auto_scroll = false;
        stored != next
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn cycle_diagram(&mut self, direction: i32) {
        let diagrams = crate::alphacode_tui::tui::mermaid::get_active_diagrams();
        let count = diagrams.len();
        if count == 0 {
            return;
        }
        let current = self.diagram_index.min(count - 1);
        let next = if direction < 0 {
            if current == 0 { count - 1 } else { current - 1 }
        } else if current + 1 >= count {
            0
        } else {
            current + 1
        };
        self.diagram_index = next;
        self.reset_diagram_view_to_fit();
        self.last_visible_diagram_hash = diagrams.get(next).map(|diagram| diagram.hash);
        self.set_status_notice(format!("Diagram {}/{}", next + 1, count));
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn pan_diagram(&mut self, dx: i32, dy: i32) {
        self.diagram_scroll_x = (self.diagram_scroll_x + dx).max(0);
        self.diagram_scroll_y = (self.diagram_scroll_y + dy).max(0);
    }
}

impl App {
    pub(super) fn diagram_pane_ratio_limits(&self) -> (u8, u8) {
        match self.diagram_pane_position {
            crate::config::DiagramPanePosition::Side => (25, 100),
            crate::config::DiagramPanePosition::Top => (20, 100),
        }
    }
}

impl App {
    pub(super) fn set_diagram_pane_ratio(&mut self, next: i16, animate: bool, announce: bool) {
        let (min_ratio, max_ratio) = self.diagram_pane_ratio_limits();
        let next = next.clamp(min_ratio as i16, max_ratio as i16) as u8;
        let current_target = self.diagram_pane_ratio_target;
        if next == current_target {
            if !animate {
                self.diagram_pane_ratio = next;
                self.diagram_pane_ratio_from = next;
                self.diagram_pane_anim_start = None;
            }
            return;
        }

        if animate {
            self.diagram_pane_ratio_from = self.animated_diagram_pane_ratio();
            self.diagram_pane_ratio_target = next;
            self.diagram_pane_anim_start = Some(Instant::now());
        } else {
            self.diagram_pane_ratio = next;
            self.diagram_pane_ratio_from = next;
            self.diagram_pane_ratio_target = next;
            self.diagram_pane_anim_start = None;
        }

        self.handle_diagram_geometry_change();

        if announce {
            self.set_status_notice(format!("Diagram pane: {}%", next));
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn animated_diagram_pane_ratio(&self) -> u8 {
        let Some(start) = self.diagram_pane_anim_start else {
            return self.diagram_pane_ratio_target;
        };
        let elapsed = start.elapsed().as_secs_f32();
        let t = (elapsed / Self::DIAGRAM_PANE_ANIM_DURATION).clamp(0.0, 1.0);
        let t = t * t * (3.0 - 2.0 * t);
        let from = self.diagram_pane_ratio_from as f32;
        let to = self.diagram_pane_ratio_target as f32;
        (from + (to - from) * t).round() as u8
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn adjust_diagram_pane_ratio(&mut self, delta: i8) {
        let next = self.diagram_pane_ratio_target as i16 + delta as i16;
        self.diagram_pane_ratio_user_adjusted = true;
        self.set_diagram_pane_ratio(next, true, true);
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn set_diagram_pane_ratio_immediate(
        &mut self,
        next: u8,
    ) {
        self.diagram_pane_ratio_user_adjusted = true;
        self.set_diagram_pane_ratio(next as i16, false, false);
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn set_side_panel_ratio_preset(&mut self, next: u8) {
        self.set_diagram_pane_ratio(next as i16, false, false);
        self.set_status_notice(format!("Side panel: {}%", self.diagram_pane_ratio_target));
    }
}

impl App {
    /// Toggle whether inline transcript images render expanded or as
    /// collapsed label stubs. Persisted so the choice survives restarts and
    /// session resumes.
    pub(in crate::alphacode_tui::tui::app) fn toggle_inline_images(&mut self) {
        self.inline_images_visible = !self.inline_images_visible;
        super::super::ui_prefs::save_inline_images_visible(self.inline_images_visible);
        self.set_status_notice(if self.inline_images_visible {
            "Inline images: ON".to_string()
        } else {
            let alt = crate::alphacode_tui_core::keybind::alt_chord("Shift+I");
            format!("Inline images: hidden ({alt} to show)")
        });
    }
}

impl App {
    /// Toggle the per-image inline expand level (Fit <-> Large) for
    /// `image_id`. Bumps `expanded_images_version` so the body/full-prep
    /// caches rebuild with the new placeholder geometry. Returns the new level.
    pub(in crate::alphacode_tui::tui::app) fn cycle_image_expand(
        &mut self,
        image_id: u64,
    ) -> crate::alphacode_tui::tui::ui::inline_image_ui::ImageExpandLevel {
        use crate::alphacode_tui::tui::ui::inline_image_ui::ImageExpandLevel;
        let current = self
            .expanded_images
            .get(&image_id)
            .copied()
            .unwrap_or_default();
        let next = current.next();
        if matches!(next, ImageExpandLevel::Fit) {
            self.expanded_images.remove(&image_id);
        } else {
            self.expanded_images.insert(image_id, next);
        }
        self.expanded_images_version = self.expanded_images_version.wrapping_add(1);
        let status = match next {
            ImageExpandLevel::Fit => "Image size: fit",
            ImageExpandLevel::Large => "Image size: large",
            ImageExpandLevel::Full => "Image size: full",
        };
        self.set_status_notice(status);
        next
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn toggle_side_panel(&mut self) {
        if self.side_panel_user_hidden {
            self.side_panel_user_hidden = false;
            self.side_panel_explicit_hidden = false;
            self.pinned_images_auto_hide_deadline = None;
            if self.side_panel.pages.is_empty() {
                if self.side_pane_has_visual_images_ignoring_user_hidden() {
                    self.sync_diagram_fit_context();
                    self.set_status_notice("Image side panel: ON");
                } else {
                    self.toggle_diagram_pane();
                }
                return;
            }
        }

        if self.side_pane_has_visual_images() {
            self.side_panel_user_hidden = true;
            self.side_panel_explicit_hidden = true;
            self.pinned_images_auto_hide_deadline = None;
            self.set_diff_pane_focus(false);
            self.sync_diagram_fit_context();
            self.set_status_notice("Image side panel: OFF");
            return;
        }

        if self.side_panel.pages.is_empty() {
            self.toggle_diagram_pane();
            return;
        }

        if self.side_panel.focused_page().is_some() {
            self.last_side_panel_focus_id = self.side_panel.focused_page_id.clone();
            self.side_panel.focused_page_id = None;
            self.side_panel_user_hidden = true;
            self.side_panel_explicit_hidden = true;
            if !self.diff_pane_visible() {
                self.set_diff_pane_focus(false);
            }
            self.sync_diagram_fit_context();
            self.set_status_notice("Side panel: OFF");
            return;
        }

        let restore_id = self
            .last_side_panel_focus_id
            .as_deref()
            .filter(|id| self.side_panel.pages.iter().any(|page| page.id == *id))
            .map(str::to_owned)
            .or_else(|| self.side_panel.pages.first().map(|page| page.id.clone()));

        let Some(restore_id) = restore_id else {
            self.toggle_diagram_pane();
            return;
        };

        self.side_panel.focused_page_id = Some(restore_id.clone());
        self.last_side_panel_focus_id = Some(restore_id);
        self.side_panel_user_hidden = false;
        self.side_panel_explicit_hidden = false;
        self.sync_diagram_fit_context();
        let status = self
            .side_panel
            .focused_page()
            .map(|page| format!("Side panel: {}", page.title))
            .unwrap_or_else(|| "Side panel: ON".to_string());
        self.set_status_notice(status);
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn adjust_diagram_zoom(&mut self, delta: i8) {
        let next = (self.diagram_zoom as i16 + delta as i16).clamp(50, 200) as u8;
        if next != self.diagram_zoom {
            self.diagram_zoom = next;
            self.set_status_notice(format!("Diagram zoom: {}%", next));
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn toggle_diagram_pane(&mut self) {
        if self.diagram_mode != crate::config::DiagramDisplayMode::Pinned {
            self.diagram_mode = crate::config::DiagramDisplayMode::Pinned;
        }
        super::super::super::markdown::set_diagram_mode_override(Some(self.diagram_mode));
        self.diagram_pane_enabled = !self.diagram_pane_enabled;
        if !self.diagram_pane_enabled {
            self.diagram_focus = false;
        }
        let status = if self.diagram_pane_enabled {
            "Diagram pane: ON"
        } else {
            "Diagram pane: OFF"
        };
        self.set_status_notice(status);
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn toggle_diagram_pane_position(&mut self) {
        use crate::alphacode_tui::config::DiagramPanePosition;
        self.diagram_pane_position = match self.diagram_pane_position {
            DiagramPanePosition::Side => DiagramPanePosition::Top,
            DiagramPanePosition::Top => DiagramPanePosition::Side,
        };
        let (min_ratio, max_ratio) = self.diagram_pane_ratio_limits();
        self.diagram_pane_ratio_target = self.diagram_pane_ratio_target.clamp(min_ratio, max_ratio);
        self.diagram_pane_ratio = self.diagram_pane_ratio_target;
        self.diagram_pane_ratio_from = self.diagram_pane_ratio_target;
        self.diagram_pane_anim_start = None;
        self.handle_diagram_geometry_change();
        let label = match self.diagram_pane_position {
            DiagramPanePosition::Side => "side",
            DiagramPanePosition::Top => "top",
        };
        self.set_status_notice(format!("Diagram pane: {}", label));
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn pop_out_diagram(&mut self) {
        let diagrams = super::super::super::mermaid::get_active_diagrams();
        let total = diagrams.len();
        if total == 0 {
            self.set_status_notice("No diagrams to open");
            return;
        }
        let index = self.diagram_index.min(total - 1);
        let diagram = &diagrams[index];
        if let Some(path) = super::super::super::mermaid::get_cached_path(diagram.hash) {
            if path.exists() {
                match super::super::helpers::open_path_or_url_detached(&path) {
                    Ok(_) => self.set_status_notice(format!(
                        "Opened diagram {}/{} in viewer",
                        index + 1,
                        total
                    )),
                    Err(e) => self.set_status_notice(format!("Failed to open: {}", e)),
                }
            } else {
                self.set_status_notice("Diagram image not found on disk");
            }
        } else {
            self.set_status_notice("Diagram not cached");
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn handle_diagram_ctrl_key(
        &mut self,
        code: KeyCode,
        diagram_available: bool,
    ) -> bool {
        self.restore_chat_focus_if_pane_is_hidden();
        let layout = super::super::super::ui::last_layout_snapshot();
        if diagram_available && layout.is_none_or(|layout| layout.diagram_area.is_some()) {
            match code {
                KeyCode::Left => {
                    if !self.diagram_focus {
                        return false;
                    }
                    self.cycle_diagram(-1);
                    return true;
                }
                KeyCode::Right => {
                    if !self.diagram_focus {
                        return false;
                    }
                    self.cycle_diagram(1);
                    return true;
                }
                KeyCode::Char('h') => {
                    if !self.diagram_focus {
                        return false;
                    }
                    self.set_diagram_focus(false);
                    return true;
                }
                KeyCode::Char('l') => {
                    self.set_diagram_focus(true);
                    return true;
                }
                _ => {}
            }
        }
        if self.diff_pane_visible() && layout.is_none_or(|layout| layout.diff_pane_area.is_some()) {
            match code {
                KeyCode::Char('l') => {
                    self.set_diff_pane_focus(true);
                    return true;
                }
                KeyCode::Char('h') => {
                    self.set_diff_pane_focus(false);
                    return true;
                }
                _ => {}
            }
        }
        false
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn ctrl_prompt_rank(
        code: &KeyCode,
        modifiers: KeyModifiers,
    ) -> Option<usize> {
        if !modifiers.contains(KeyModifiers::CONTROL)
            || modifiers.contains(KeyModifiers::ALT)
            || modifiers.contains(KeyModifiers::SHIFT)
        {
            return None;
        }
        match code {
            KeyCode::Char(c) if ('5'..='9').contains(c) => Some((*c as u8 - b'0') as usize),
            _ => None,
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn ctrl_side_panel_ratio_preset(
        code: &KeyCode,
        modifiers: KeyModifiers,
    ) -> Option<u8> {
        if !modifiers.contains(KeyModifiers::CONTROL)
            || modifiers.contains(KeyModifiers::ALT)
            || modifiers.contains(KeyModifiers::SHIFT)
        {
            return None;
        }
        match code {
            KeyCode::Char('1') => Some(25),
            KeyCode::Char('2') => Some(50),
            KeyCode::Char('3') => Some(75),
            KeyCode::Char('4') => Some(100),
            _ => None,
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn handle_diagram_focus_key(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
        diagram_available: bool,
    ) -> bool {
        self.restore_chat_focus_if_pane_is_hidden();
        if !diagram_available || !self.diagram_focus || modifiers.contains(KeyModifiers::CONTROL) {
            return false;
        }

        match code {
            KeyCode::Char('h') | KeyCode::Left => self.pan_diagram(-4, 0),
            KeyCode::Char('l') | KeyCode::Right => self.pan_diagram(4, 0),
            KeyCode::Char('k') | KeyCode::Up => self.pan_diagram(0, -3),
            KeyCode::Char('j') | KeyCode::Down => self.pan_diagram(0, 3),
            KeyCode::Char('+') | KeyCode::Char('=') => self.adjust_diagram_pane_ratio(5),
            KeyCode::Char('-') | KeyCode::Char('_') => self.adjust_diagram_pane_ratio(-5),
            KeyCode::Char(']') => self.adjust_diagram_zoom(10),
            KeyCode::Char('[') => self.adjust_diagram_zoom(-10),
            KeyCode::Char('o') => self.pop_out_diagram(),
            KeyCode::Esc => {
                self.set_diagram_focus(false);
            }
            _ => {}
        }

        true
    }
}
