//! Chat scroll.
use super::*;

type MessageLinesCache = Option<(usize, String, usize, u64, usize, usize)>;
type StreamingLinesCache = Option<(usize, String, u64, usize, usize, usize)>;

impl App {
    pub(in crate::alphacode_tui::tui::app) fn scroll_max_estimate(&self) -> usize {
        let renderer_max = super::super::super::ui::last_max_scroll();
        let Some(layout) = super::super::super::ui::last_layout_snapshot() else {
            return renderer_max.max(
                self.display_messages
                    .len()
                    .saturating_mul(100)
                    .saturating_add(self.streaming.streaming_text.len()),
            );
        };

        // In the steady state the renderer has already computed the exact scroll
        // extent from the prepared/cached transcript. Avoid re-walking and
        // measuring every message on each scroll input, which is noticeable in
        // very long sessions. The estimate below is only needed while streaming
        // can make LAST_MAX_SCROLL stale between frames.
        if renderer_max > 0 && !self.is_processing && self.streaming.streaming_text.is_empty() {
            return renderer_max;
        }

        // While streaming, input can arrive after new text has been appended but before the next
        // full frame recomputes LAST_MAX_SCROLL.  Using only the stale rendered max makes the first
        // scroll-up convert from bottom-follow mode to an absolute offset that is too close to the
        // top, so the viewport appears to jump/shift as the transcript grows.  Keep the renderer's
        // exact value when available, but never let the estimate fall behind the current transcript.
        let width = layout.messages_area.width.max(1) as usize;
        let viewport = layout.messages_area.height as usize;
        let estimated_lines = self.estimated_chat_wrapped_lines(width);
        let estimated_max = estimated_lines.saturating_sub(viewport);
        renderer_max.max(estimated_max)
    }
}

impl App {
    pub(super) fn estimated_chat_wrapped_lines(&self, width: usize) -> usize {
        use unicode_width::UnicodeWidthStr;

        fn wrapped_text_lines(text: &str, width: usize) -> usize {
            if text.is_empty() {
                return 0;
            }
            text.lines()
                .map(|line| UnicodeWidthStr::width(line).max(1).div_ceil(width))
                .sum::<usize>()
                .max(1)
        }

        // Summing wrapped lines across the whole transcript on every scroll input
        // is O(messages) and noticeable on long sessions while streaming (when the
        // renderer's exact LAST_MAX_SCROLL can be momentarily stale). The history
        // portion only changes when `display_messages_version` changes, so memoize
        // it per session, message allocation, version, and width; app instances can
        // share this thread, and their per-app versions may otherwise collide.
        thread_local! {
            static MESSAGE_LINES_CACHE: std::cell::RefCell<MessageLinesCache> =
                const { std::cell::RefCell::new(None) };
            static STREAMING_LINES_CACHE: std::cell::RefCell<StreamingLinesCache> =
                const { std::cell::RefCell::new(None) };
        }

        let message_lines = MESSAGE_LINES_CACHE.with(|cache| {
            let messages_ptr = self.display_messages.as_ptr() as usize;
            let app_ptr = self as *const Self as usize;
            let cached_lines = cache.borrow().as_ref().and_then(
                |(cached_app_ptr, session_id, cached_ptr, version, cached_width, lines)| {
                    (*cached_app_ptr == app_ptr
                        && session_id == &self.session.id
                        && *cached_ptr == messages_ptr
                        && *version == self.display_messages_version
                        && *cached_width == width)
                        .then_some(*lines)
                },
            );
            if let Some(lines) = cached_lines {
                return lines;
            }
            let lines = self
                .display_messages
                .iter()
                .map(|message| wrapped_text_lines(&message.content, width))
                .sum::<usize>();
            *cache.borrow_mut() = Some((
                app_ptr,
                self.session.id.clone(),
                messages_ptr,
                self.display_messages_version,
                width,
                lines,
            ));
            lines
        });

        let streaming_lines = STREAMING_LINES_CACHE.with(|cache| {
            let text = &self.streaming.streaming_text;
            let app_ptr = self as *const Self as usize;
            let cached_lines = cache.borrow().as_ref().and_then(
                |(cached_app_ptr, session_id, cached_version, cached_len, cached_width, lines)| {
                    (*cached_app_ptr == app_ptr
                        && session_id == &self.session.id
                        && *cached_version == self.streaming.streaming_text_version
                        && *cached_len == text.len()
                        && *cached_width == width)
                        .then_some(*lines)
                },
            );
            if let Some(lines) = cached_lines {
                return lines;
            }
            let lines = wrapped_text_lines(text, width);
            *cache.borrow_mut() = Some((
                app_ptr,
                self.session.id.clone(),
                self.streaming.streaming_text_version,
                text.len(),
                width,
                lines,
            ));
            lines
        });

        message_lines.saturating_add(streaming_lines)
    }
}

impl App {
    /// Whether the transcript has content to reveal in the given direction.
    ///
    /// Used to decide whether an *unmodified* arrow key should move the
    /// viewport or be treated as prompt-history navigation. The composer is
    /// empty for most of a turn (and always empty while the agent works), and
    /// history recall was unconditionally winning there, so an unmodified `Up`
    /// never reached the scroll handler at all: pressing it dropped the last
    /// prompt into the composer instead of moving the view.
    pub(in crate::alphacode_tui::tui::app) fn chat_can_scroll(&self, up: bool) -> bool {
        // A settling history prepend is driven by the anchor, so motion is
        // always available in both directions while it is pending.
        if self.pending_history_anchor.is_some() {
            return true;
        }
        // Deliberately the renderer's published extent, not
        // `scroll_max_estimate()`. The estimate is an upper bound chosen to
        // keep a scrolling *offset* sane, and its no-layout fallback is
        // `messages * 100`; asking it "can the view move right now?" would
        // answer yes for a transcript that has never been rendered or that
        // fits on screen. `last_max_scroll` is the exact extent of the last
        // frame, and is 0 when there is genuinely nothing to scroll to.
        let rendered_max = super::super::super::ui::last_max_scroll();
        if up {
            return rendered_max > 0;
        }
        // Downward scrolling is only meaningful while paused above the bottom;
        // pinned to the bottom, `Up` is the only direction with somewhere to go.
        self.auto_scroll_paused
            && self.scroll_offset < self.chat_scroll_ceiling(self.scroll_max_estimate())
    }
}

impl App {
    /// Largest absolute scroll offset the transcript can currently show, given
    /// the best available estimate of its extent (`max`).
    ///
    /// The renderer's exact extent is authoritative only once it has caught up
    /// with the transcript. While the agent is streaming, `last_max_scroll`
    /// trails text that has already been appended but not yet rendered, so
    /// treating it as a hard ceiling pins a reader who scrolls up to the bottom
    /// of the frame they can currently see: the keystroke is absorbed and the
    /// viewport does not move at all. This is why `scroll_down` only trusts
    /// `rendered_max` when it is non-zero *and* the transcript is quiescent,
    /// and why `scroll_up` has to use the same rule rather than clamping
    /// unconditionally.
    pub(super) fn chat_scroll_ceiling(&self, max: usize) -> usize {
        let rendered_max = super::super::super::ui::last_max_scroll();
        if rendered_max == 0 {
            return max;
        }
        if self.is_processing || !self.streaming.streaming_text.is_empty() {
            // Streaming: the renderer's ceiling is behind the real content, so
            // prefer the live estimate and let the next frame catch up.
            return max;
        }
        rendered_max.min(max)
    }
}

impl App {
    /// Scroll the chat transcript up by `amount` lines.
    ///
    /// Returns `true` if the stored scroll position actually changed. Callers
    /// (e.g. the mouse-wheel queue) rely on this to avoid accumulating
    /// "phantom" scroll once the viewport is already pinned to the top.
    pub(in crate::alphacode_tui::tui::app) fn scroll_up(&mut self, amount: usize) -> bool {
        // Scrolling up cancels any pending overscroll rebound line immediately
        // and ends the current downward gesture, so a subsequent scroll down
        // starts a fresh gesture evaluated from wherever the view is then.
        self.chat_overscroll_last = None;
        self.chat_scroll_down_last = None;
        self.chat_scroll_gesture_from_bottom = false;
        // While older compacted history is still settling on screen, the renderer
        // is anchored to a distance-from-bottom rather than `scroll_offset`. Keep
        // scrolling continuous by moving the anchor itself instead of a stale
        // offset the renderer is currently ignoring.
        if let Some(mut anchor) = self.pending_history_anchor {
            let total = super::super::super::ui::last_total_wrapped_lines();
            anchor.lines_from_bottom = anchor
                .lines_from_bottom
                .saturating_add(amount)
                .min(total.max(anchor.lines_from_bottom));
            self.pending_history_anchor = Some(anchor);
            self.auto_scroll_paused = true;
            self.maybe_queue_compacted_history_load();
            // Force a full repaint: ratatui's diff does not re-emit the trailing
            // cell after a wide grapheme (emoji/CJK) when the symbol is unchanged,
            // so terminals like kitty/foot leave a stale "ghost" char from the
            // previous frame. See ratatui issue #2357. Buffer invalidation re-emits
            // every cell without the ED2 clear escape that made images flicker
            // during scroll (issue #404).
            self.request_full_repaint();
            return true;
        }
        let before = (self.scroll_offset, self.auto_scroll_paused);
        if !self.auto_scroll_paused {
            // Converting from bottom-follow mode to an absolute offset.
            //
            // The extent MUST be the one the renderer will clamp against
            // (`last_max_scroll`), never `scroll_max_estimate()`: the estimate
            // is deliberately inflated while streaming so it never falls behind
            // text that has been appended but not yet drawn, and converting
            // against an inflated extent puts the stored offset above the real
            // top of the transcript. The next frame clamps it back down, the
            // viewport lands somewhere unrelated to where the reader was, and
            // every following scroll-up is a no-op because the offset is already
            // pinned to zero. That is the reported symptom: the cursor appears at
            // a random place and the transcript will not scroll up (issue #6).
            //
            // `scroll_max_estimate()` remains the fallback for the window before
            // the first frame has reported an extent at all.
            let rendered_max = super::super::super::ui::last_max_scroll();
            let max = if rendered_max > 0 {
                rendered_max
            } else {
                self.scroll_max_estimate()
            };
            let current_abs = max.saturating_sub(self.scroll_offset);
            self.scroll_offset = current_abs.saturating_sub(amount);
            self.scroll_offset = self.scroll_offset.min(max);
        } else {
            // Already paused: move up by whole lines, never past the top.
            //
            // Clamped against the same renderer extent as the conversion above.
            // `chat_scroll_ceiling` returns the *inflated estimate* while
            // streaming, so it never clamped an offset the renderer would then
            // pull down: the stored position and the drawn position disagreed,
            // which is what made continued upward scrolling look broken mid-run.
            let rendered_max = super::super::super::ui::last_max_scroll();
            let max = if rendered_max > 0 {
                rendered_max
            } else {
                self.scroll_max_estimate()
            };
            self.scroll_offset = self.scroll_offset.saturating_sub(amount);
            self.scroll_offset = self.scroll_offset.min(max);
        }
        self.auto_scroll_paused = true;
        // If the upward scroll bottomed out against the top of the currently
        // loaded content, fold the unsatisfied intent into the prefetch as
        // overshoot so the newly loaded history scrolls into view smoothly.
        let overshoot = if self.scroll_offset == 0 { amount } else { 0 };
        self.maybe_queue_compacted_history_load_with_overshoot(overshoot);
        let changed = before != (self.scroll_offset, self.auto_scroll_paused);
        if changed {
            // See note above (ratatui #2357): force a clean repaint on scroll so
            // wide-grapheme trailing cells cannot leave a ghost character.
            self.request_full_repaint();
        }
        changed
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn pause_chat_auto_scroll(&mut self) {
        if self.auto_scroll_paused {
            return;
        }

        // Same extent the renderer clamps against. This path is reached when the
        // reader starts a drag-select, which is a *sticky* pause: whatever
        // offset is stored here has to survive many frames of streaming output.
        // Deriving it from the inflated estimate put it above the real top, so
        // the very next frame clamped the view somewhere else and the reader
        // lost their place mid-session.
        let rendered_max = super::super::super::ui::last_max_scroll();
        let max = if rendered_max > 0 {
            rendered_max
        } else {
            self.scroll_max_estimate()
        };

        self.scroll_offset = max.saturating_sub(self.scroll_offset.min(max));
        self.auto_scroll_paused = true;
    }
}

impl App {
    /// Scroll the chat transcript down by `amount` lines.
    ///
    /// Returns `true` if the stored scroll position actually changed. When the
    /// view is already following the bottom this is a no-op and returns
    /// `false`, so the mouse-wheel queue does not accumulate phantom scroll
    /// that would later have to be undone before scrolling up moves the view.
    pub(in crate::alphacode_tui::tui::app) fn scroll_down(&mut self, amount: usize) -> bool {
        // Segment downward motion into gestures: a pause longer than
        // `OVERSCROLL_GESTURE_GAP` starts a new gesture. Record whether this
        // gesture began while already pinned to the bottom; only such gestures
        // may reveal the elastic overscroll line below.
        let now = Instant::now();
        let new_gesture = self
            .chat_scroll_down_last
            .map(|last| now.saturating_duration_since(last) > Self::OVERSCROLL_GESTURE_GAP)
            .unwrap_or(true);
        self.chat_scroll_down_last = Some(now);
        if new_gesture {
            self.chat_scroll_gesture_from_bottom = self.chat_pinned_to_bottom();
        }
        // Mirror `scroll_up`: while an older-history prepend is still settling,
        // the renderer is anchored to distance-from-bottom, so move the anchor
        // toward the bottom instead of a stale `scroll_offset`.
        if let Some(mut anchor) = self.pending_history_anchor {
            if anchor.lines_from_bottom == 0 {
                if self.chat_scroll_gesture_from_bottom {
                    self.register_chat_overscroll();
                }
                return false;
            }
            anchor.lines_from_bottom = anchor.lines_from_bottom.saturating_sub(amount);
            self.pending_history_anchor = Some(anchor);
            // ratatui #2357: clean repaint on scroll to avoid wide-grapheme ghosts.
            self.request_full_repaint();
            return true;
        }
        if !self.auto_scroll_paused {
            // Already pinned to the bottom: a further downward scroll is an
            // "overscroll". Only reveal the elastic status line when the whole
            // gesture started here at the bottom; momentum left over from a
            // scroll that just arrived at the bottom is swallowed silently.
            if self.chat_scroll_gesture_from_bottom {
                self.register_chat_overscroll();
            }
            return false;
        }
        let before = self.scroll_offset;
        let max = self.scroll_max_estimate();
        let rendered_max = super::super::super::ui::last_max_scroll();
        // The renderer's exact extent is the authoritative ceiling. Only fall
        // back to the (possibly inflated) estimate while streaming can leave
        // `rendered_max` stale at 0 even though there is content to scroll.
        let bottom_threshold = if rendered_max > 0 {
            rendered_max.min(max)
        } else if self.is_processing || !self.streaming.streaming_text.is_empty() {
            max
        } else {
            // Not streaming and nothing to scroll: we are already at the bottom.
            0
        };
        self.scroll_offset = self.scroll_offset.saturating_add(amount);
        let changed = if self.scroll_offset >= bottom_threshold {
            self.follow_chat_bottom();
            true
        } else {
            // Never let the stored offset grow past the largest offset that
            // still moves the rendered viewport. Otherwise scrolling down at
            // (or near) the bottom silently accumulates "phantom" offset that
            // later has to be undone before scrolling up moves the view again.
            self.scroll_offset = self.scroll_offset.min(bottom_threshold);
            self.scroll_offset != before
        };
        if changed {
            // ratatui #2357: clean repaint on scroll to avoid wide-grapheme ghosts.
            self.request_full_repaint();
        }
        changed
    }
}

impl App {
    /// Whether the chat viewport is currently pinned to (following) the
    /// bottom of the transcript.
    pub(super) fn chat_pinned_to_bottom(&self) -> bool {
        if let Some(anchor) = self.pending_history_anchor {
            anchor.lines_from_bottom == 0
        } else {
            !self.auto_scroll_paused
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn follow_chat_bottom(&mut self) {
        self.pending_history_anchor = None;
        self.scroll_offset = 0;
        self.auto_scroll_paused = false;
        super::super::super::ui::request_tail_follow_snap();
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn jump_to_latest_reply(&mut self) {
        if self.mouse_scroll_target == Some(MouseScrollTarget::Chat) {
            self.mouse_scroll_queue = 0;
            self.mouse_scroll_target = None;
            self.last_mouse_scroll = None;
        }
        self.follow_chat_bottom();
        self.request_full_repaint();
    }
}

impl App {
    /// Scroll the chat transcript to an absolute top-line index. Used by the
    /// native-scrollbar thumb drag: unlike `scroll_up`/`scroll_down` this sets
    /// a target directly instead of stepping, clamped against the same
    /// renderer extent the draw pass clamps against.
    pub(in crate::alphacode_tui::tui::app) fn set_chat_scroll_absolute(&mut self, target: usize) {
        // While compacted history is settling, the renderer is anchored to a
        // distance-from-bottom rather than `scroll_offset`; move the anchor
        // exactly as `scroll_down`'s anchor branch does.
        if let Some(mut anchor) = self.pending_history_anchor {
            let total = super::super::super::ui::last_total_wrapped_lines();
            anchor.lines_from_bottom = total.saturating_sub(target.min(total));
            self.pending_history_anchor = Some(anchor);
            self.request_full_repaint();
            return;
        }
        let rendered_max = super::super::super::ui::last_max_scroll();
        let max = if rendered_max > 0 {
            rendered_max
        } else {
            self.scroll_max_estimate()
        };
        if max > 0 && target >= max {
            // Dragging to (or past) the bottom resumes tail-follow, the same
            // resting state a scroll_down journey ending at the bottom gets.
            self.follow_chat_bottom();
            return;
        }
        let target = target.min(max);
        let changed = target != self.scroll_offset || !self.auto_scroll_paused;
        self.scroll_offset = target;
        self.auto_scroll_paused = true;
        if changed {
            // ratatui #2357: clean repaint on scroll to avoid ghost cells.
            self.request_full_repaint();
        }
    }
}

impl App {
    /// Mouse interaction with the native chat scrollbar. Press grabs (or
    /// jumps to) the thumb, drag scrubs the transcript with the thumb glued to
    /// the pointer's original grab offset, release ends the scrub. Returns
    /// `None` for every event off the scrollbar column so the rest of the
    /// mouse pipeline — copy selection, carets, diagrams — is untouched.
    pub(in crate::alphacode_tui::tui::app) fn handle_chat_scrollbar_mouse(
        &mut self,
        mouse: MouseEvent,
    ) -> Option<&'static str> {
        if mouse.kind == MouseEventKind::Up(MouseButton::Left) {
            return self
                .scrollbar_drag_rows
                .take()
                .map(|_| "chat_scrollbar_release");
        }
        let geometry = super::super::super::ui::last_chat_scrollbar_geometry()?;
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                match geometry.press(mouse.column, mouse.row)? {
                    ScrollbarPress::Thumb(grab) => {
                        self.scrollbar_drag_rows = Some(grab);
                        Some("chat_scrollbar_grab")
                    }
                    // VS Code-style track behavior: a press off the thumb jumps
                    // it centered on the press row and arms the drag, so the
                    // common press-scrub-release gesture stays smooth.
                    ScrollbarPress::Above | ScrollbarPress::Below => {
                        let grab = geometry.thumb_height / 2;
                        let target = geometry.drag_scroll(mouse.row, grab)?;
                        self.scrollbar_drag_rows = Some(grab);
                        self.set_chat_scroll_absolute(target);
                        Some("chat_scrollbar_jump")
                    }
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let grab = self.scrollbar_drag_rows?;
                let target = geometry.drag_scroll(mouse.row, grab)?;
                self.set_chat_scroll_absolute(target);
                Some("chat_scrollbar_drag")
            }
            // Wheel gestures over the scrollbar column stay with the general
            // transcript wheel path; only thumb scrubbing is owned here.
            _ => None,
        }
    }
}

impl App {
    /// Record an overscroll tick (downward scroll while already pinned to the
    /// bottom). Reveals the elastic status line below the input and (re)starts
    /// the dwell window after which it rebounds away. Only meaningful in the
    /// `overscroll` mode; `off` never shows the line and `on` always does.
    pub(in crate::alphacode_tui::tui::app) fn register_chat_overscroll(&mut self) {
        if matches!(
            self.overscroll_status_mode,
            crate::config::OverscrollStatusMode::Overscroll
        ) {
            self.chat_overscroll_last = Some(Instant::now());
        }
    }
}

impl App {
    /// Whether the overscroll status line is currently revealed.
    pub(in crate::alphacode_tui::tui::app) fn chat_overscroll_active(&self) -> bool {
        match self.overscroll_status_mode {
            crate::config::OverscrollStatusMode::Off => false,
            crate::config::OverscrollStatusMode::On => true,
            crate::config::OverscrollStatusMode::Overscroll => self
                .chat_overscroll_last
                .map(|t| t.elapsed() < Self::OVERSCROLL_DWELL)
                .unwrap_or(false),
        }
    }
}

impl App {
    /// Seconds remaining in the overscroll dwell window before the line
    /// rebounds away. Returns `None` when the overscroll line is not currently
    /// shown. Drives the visible `(overscroll x.x)` countdown so users can see
    /// the line is temporary. Always `None` when the line is pinned on or off
    /// by config (no countdown to show).
    pub(in crate::alphacode_tui::tui::app) fn chat_overscroll_remaining(&self) -> Option<f32> {
        if !matches!(
            self.overscroll_status_mode,
            crate::config::OverscrollStatusMode::Overscroll
        ) {
            return None;
        }
        let last = self.chat_overscroll_last?;
        let elapsed = last.elapsed();
        if elapsed >= Self::OVERSCROLL_DWELL {
            return None;
        }
        Some(Self::OVERSCROLL_DWELL.saturating_sub(elapsed).as_secs_f32())
    }
}

impl App {
    /// Drive the overscroll dwell timer. Returns `true` when the revealed state
    /// changed (so the caller can request a redraw). Called every tick.
    pub(in crate::alphacode_tui::tui::app) fn update_chat_overscroll(&mut self) -> bool {
        if let Some(t) = self.chat_overscroll_last
            && t.elapsed() >= Self::OVERSCROLL_DWELL
        {
            self.chat_overscroll_last = None;
            return true;
        }
        false
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn debug_scroll_up(&mut self, amount: usize) {
        self.scroll_up(amount);
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn debug_scroll_down(&mut self, amount: usize) {
        self.scroll_down(amount);
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn debug_scroll_top(&mut self) {
        self.scroll_offset = 0;
        self.auto_scroll_paused = true;
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn debug_scroll_bottom(&mut self) {
        self.follow_chat_bottom();
    }
}
