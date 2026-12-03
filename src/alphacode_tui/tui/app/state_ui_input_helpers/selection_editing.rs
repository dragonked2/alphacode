//! Selection editing.
use super::*;

impl App {
    // ---------------------------------------------------------------------
    // Composer text selection
    //
    // The composer is a real text field, so it needs the text-field verbs:
    // select a range, replace it, cut it, copy it. Mouse drags already
    // worked (they go through the shared copy-selection machinery); these
    // helpers add the keyboard half so editing the middle of a long prompt
    // never requires both hands.
    // ---------------------------------------------------------------------

    /// Byte range of the current composer selection, sorted ascending.
    ///
    /// Returns `None` when nothing is selected. The range is always within
    /// the current draft's bounds, even if the draft was edited underneath an
    /// existing anchor.
    pub fn input_selection_range(&self) -> Option<(usize, usize)> {
        let anchor = self.input_selection_anchor?;
        let anchor = anchor.min(self.input.len());
        let cursor = self.cursor_pos.min(self.input.len());
        if anchor == cursor {
            return None;
        }
        Some(if anchor < cursor {
            (anchor, cursor)
        } else {
            (cursor, anchor)
        })
    }
}

impl App {
    /// Whether the composer currently has a non-empty text selection.
    pub fn has_input_selection(&self) -> bool {
        self.input_selection_range().is_some()
    }
}

impl App {
    /// The selected text, if any.
    pub fn selected_input_text(&self) -> Option<String> {
        let (start, end) = self.input_selection_range()?;
        Some(self.pasted_contents.expand_range(&self.input, start..end))
    }
}

impl App {
    /// Extend (or start) the selection so that it ends at `pos`.
    ///
    /// The first extension anchors the selection at the current caret, which
    /// is what makes `Shift+Right` behave like every other text field.
    pub fn extend_input_selection(&mut self, pos: usize) {
        if self.input_selection_anchor.is_none() {
            self.input_selection_anchor = Some(self.cursor_pos.min(self.input.len()));
        }
        self.cursor_pos = pos.min(self.input.len());
    }
}

impl App {
    /// Re-anchor the selection at `pos` without selecting anything.
    ///
    /// Used when the caret is moved by mouse: the next `Shift+Arrow` then
    /// extends from the clicked position.
    pub fn set_input_selection_anchor(&mut self, pos: usize) {
        self.input_selection_anchor = Some(pos.min(self.input.len()));
    }
}

impl App {
    /// Drop the selection, keeping the caret where it is.
    pub fn clear_input_selection(&mut self) {
        self.input_selection_anchor = None;
    }
}

impl App {
    /// Select the whole draft.
    pub fn select_all_input(&mut self) {
        self.input_selection_anchor = Some(0);
        self.cursor_pos = self.input.len();
    }
}

impl App {
    /// Remove the selected text without recording an undo snapshot.
    ///
    /// Used by the insert path, which records its own snapshot for the whole
    /// replace-the-selection operation.
    pub(super) fn take_input_selection(&mut self) -> Option<(usize, usize)> {
        let (start, end) = self.input_selection_range()?;
        self.replace_input_range(start..end, "");
        self.cursor_pos = start;
        self.input_selection_anchor = None;
        Some((start, end))
    }
}

impl App {
    /// Remove the selected text before an insertion, without an undo snapshot.
    pub(in crate::alphacode_tui::tui::app) fn take_input_selection_for_insert(
        &mut self,
    ) -> Option<(usize, usize)> {
        self.take_input_selection()
    }
}

impl App {
    /// Delete the selected text. Returns `true` when a selection was removed.
    pub fn delete_input_selection(&mut self) -> bool {
        if self.input_selection_range().is_none() {
            return false;
        }
        self.remember_input_undo_state();
        self.take_input_selection();
        self.reset_tab_completion();
        self.sync_model_picker_preview_from_input();
        true
    }
}

impl App {
    /// Replace the selected text with `text`. Returns `true` when a selection
    /// was replaced.
    pub fn replace_input_selection(&mut self, text: &str) -> bool {
        let Some((start, end)) = self.input_selection_range() else {
            return false;
        };
        self.remember_input_undo_state();
        self.replace_input_range(start..end, text);
        self.cursor_pos = start + text.len();
        self.input_selection_anchor = None;
        self.reset_tab_completion();
        self.sync_model_picker_preview_from_input();
        true
    }
}

impl App {
    /// Copy the composer selection to the clipboard.
    pub(in crate::alphacode_tui::tui::app) fn copy_input_selection_to_clipboard(&mut self) -> bool {
        self.copy_input_selection_to_clipboard_with(super::super::helpers::copy_to_clipboard)
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn copy_input_selection_to_clipboard_with<F>(
        &mut self,
        copy_text: F,
    ) -> bool
    where
        F: FnOnce(&str) -> bool,
    {
        let Some(text) = self.selected_input_text() else {
            self.set_status_notice("Nothing selected");
            return false;
        };
        if text.is_empty() {
            self.set_status_notice("Nothing selected");
            return false;
        }
        if copy_text(&text) {
            self.set_status_notice("Copied selection");
            true
        } else {
            self.set_status_notice("Failed to copy selection");
            false
        }
    }
}

impl App {
    /// Cut the composer selection to the clipboard.
    pub(in crate::alphacode_tui::tui::app) fn cut_input_selection_to_clipboard(&mut self) -> bool {
        self.cut_input_selection_to_clipboard_with(super::super::helpers::copy_to_clipboard)
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn cut_input_selection_to_clipboard_with<F>(
        &mut self,
        mut copy_text: F,
    ) -> bool
    where
        F: FnMut(&str) -> bool,
    {
        let Some(text) = self.selected_input_text() else {
            return false;
        };
        if text.is_empty() {
            return false;
        }
        if !copy_text(&text) {
            self.set_status_notice("Failed to copy selection");
            return false;
        }
        self.remember_input_undo_state();
        let Some((start, end)) = self.input_selection_range() else {
            return false;
        };
        self.replace_input_range(start..end, "");
        self.cursor_pos = start;
        self.input_selection_anchor = None;
        self.reset_tab_completion();
        self.sync_model_picker_preview_from_input();
        self.set_status_notice("✂ Cut selection");
        true
    }
}

impl App {
    /// The single range-edit boundary keeps compact paste tokens attached to
    /// their payloads without rescanning or expanding the draft on each key.
    pub(in crate::alphacode_tui::tui::app) fn replace_input_range(
        &mut self,
        range: std::ops::Range<usize>,
        text: &str,
    ) {
        self.pasted_contents.rebase(range.clone(), text.len());
        self.input.replace_range(range, text);
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn remember_input_undo_state(&mut self) {
        let cursor = self.cursor_pos.min(self.input.len());
        if self
            .input_undo_stack
            .back()
            .is_some_and(|(text, pos, pastes)| {
                text == &self.input && *pos == cursor && pastes == &self.pasted_contents
            })
        {
            return;
        }
        let snapshot = (self.input.clone(), cursor, self.pasted_contents.clone());
        let snapshot_bytes = snapshot.0.capacity() + snapshot.2.retained_bytes();
        // Evict oldest-first until the new snapshot fits both budgets. A single
        // snapshot larger than the byte budget is still recorded (otherwise the
        // most recent edit becomes un-undoable), and is evicted on the next
        // push; that keeps one oversized draft bounded to one copy rather than
        // being able to consume the whole budget on its own.
        while !self.input_undo_stack.is_empty()
            && (self.input_undo_stack.len() >= Self::INPUT_UNDO_LIMIT
                || self.input_undo_stack_bytes + snapshot_bytes > Self::INPUT_UNDO_MAX_BYTES)
        {
            self.drop_oldest_undo_state();
        }
        self.input_undo_stack_bytes += snapshot_bytes;
        self.input_undo_stack.push_back(snapshot);
    }
}

impl App {
    /// Remove the oldest undo snapshot and keep the byte accounting in step.
    pub(super) fn drop_oldest_undo_state(&mut self) {
        if let Some((text, _, pastes)) = self.input_undo_stack.pop_front() {
            // `capacity()` is what was added on push, but shrink the released
            // amount to the actual removal so a mismatch can never underflow.
            let released =
                (text.capacity() + pastes.retained_bytes()).min(self.input_undo_stack_bytes);
            self.input_undo_stack_bytes -= released;
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn clear_input_undo_history(&mut self) {
        self.input_undo_stack.clear();
        self.input_undo_stack_bytes = 0;
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn undo_input_change(&mut self) {
        if let Some((input, cursor_pos, pastes)) = self.input_undo_stack.pop_back() {
            let released =
                (input.capacity() + pastes.retained_bytes()).min(self.input_undo_stack_bytes);
            self.input_undo_stack_bytes -= released;
            self.input = input;
            self.pasted_contents = pastes;
            self.cursor_pos = cursor_pos.min(self.input.len());
            self.clear_input_selection();
            self.reset_tab_completion();
            self.sync_model_picker_preview_from_input();
            self.set_status_notice("↶ Input restored");
        } else {
            self.set_status_notice("Nothing to undo");
        }
    }
}

impl App {
    /// Test-only wrapper around [`Self::undo_input_change`] that reports
    /// whether an input snapshot was actually restored (the production path
    /// signals “nothing to undo” through a status notice instead).
    #[cfg(test)]
    pub fn undo_input_change_for_test(&mut self) -> bool {
        let had_snapshot = !self.input_undo_stack.is_empty();
        self.undo_input_change();
        had_snapshot
    }
}
