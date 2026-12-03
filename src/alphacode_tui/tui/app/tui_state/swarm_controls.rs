//! Swarm controls.
use super::*;

/// Session IDs recorded by `swarm` tool results (the "Spawned new agent:
/// <id>" lines in a spawn tool's output).
///
/// Pure function of the transcript so `TuiState::swarm_members_for_transcript`
/// can memoize the scan per `display_messages_version` instead of re-walking
/// every tool message on every frame.
pub(super) fn swarm_spawned_ids_from_transcript(
    display_messages: &[DisplayMessage],
) -> std::sync::Arc<std::collections::HashSet<String>> {
    std::sync::Arc::new(
        display_messages
            .iter()
            .filter_map(|message| message.tool_data.as_ref().map(|tool| (message, tool)))
            .filter(|(_, tool)| tool.name.eq_ignore_ascii_case("swarm"))
            .flat_map(|(message, _)| message.content.lines())
            .filter_map(|line| {
                line.split_once("Spawned new agent: ")
                    .map(|(_, id)| id.trim().to_string())
            })
            .collect(),
    )
}

/// The three Alt+N swarm views. Repeated presses cycle in declaration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SwarmPanelView {
    Chat,
    Controls,
    FullPage,
}

impl App {
    /// Cycle chat → inline controls → full live swarm page → chat.
    pub(crate) fn cycle_swarm_panel_view(&mut self) -> SwarmPanelView {
        if !self.inline_swarm_gallery_active() {
            self.swarm_panel_focused = false;
            self.swarm_panel_full_page = false;
            return SwarmPanelView::Chat;
        }

        let next = match (self.swarm_panel_focused, self.swarm_panel_full_page) {
            (false, _) => SwarmPanelView::Controls,
            (true, false) => SwarmPanelView::FullPage,
            (true, true) => SwarmPanelView::Chat,
        };
        match next {
            SwarmPanelView::Chat => {
                self.swarm_panel_focused = false;
                self.swarm_panel_full_page = false;
            }
            SwarmPanelView::Controls => {
                self.swarm_panel_focused = true;
                self.swarm_panel_full_page = false;
            }
            SwarmPanelView::FullPage => {
                self.swarm_panel_focused = true;
                self.swarm_panel_full_page = true;
            }
        }
        if next != SwarmPanelView::Chat {
            let count = self.inline_swarm_members().len();
            self.swarm_panel_selected = self.swarm_panel_selected.min(count.saturating_sub(1));
        }
        next
    }
}

impl App {
    #[allow(dead_code)]
    pub(crate) fn set_swarm_panel_focus(&mut self, focused: bool) {
        self.swarm_panel_focused = focused && self.inline_swarm_gallery_active();
        self.swarm_panel_full_page = false;
    }
}

impl App {
    /// Move the swarm panel selection by `delta` (e.g. +1 for next, -1 for
    /// previous), saturating at the ends.
    pub(crate) fn move_swarm_panel_selection(&mut self, delta: isize) {
        let count = self.inline_swarm_members().len();
        if count == 0 {
            return;
        }
        let cur = self.swarm_panel_selected.min(count - 1) as isize;
        let next = (cur + delta).clamp(0, count as isize - 1);
        self.swarm_panel_selected = next as usize;
    }
}

impl App {
    /// Handle a key while the swarm panel is focused. Returns true if the key was
    /// consumed.
    ///
    /// Only Esc and Alt-chords are captured (see [`swarm_panel_action_for_key`]):
    /// the panel is an overlay, not a modal, so plain typing keeps flowing to
    /// the chat input while it is focused.
    pub(crate) fn handle_swarm_panel_key(
        &mut self,
        code: crossterm::event::KeyCode,
        modifiers: crossterm::event::KeyModifiers,
    ) -> bool {
        if !self.swarm_panel_focused || !self.inline_swarm_gallery_active() {
            return false;
        }
        match swarm_panel_action_for_key(code, modifiers) {
            Some(SwarmPanelAction::SelectNext) => {
                self.move_swarm_panel_selection(1);
                true
            }
            Some(SwarmPanelAction::SelectPrev) => {
                self.move_swarm_panel_selection(-1);
                true
            }
            Some(SwarmPanelAction::PopOut) => {
                self.pop_out_selected_swarm_agent();
                true
            }
            Some(SwarmPanelAction::OpenPrompt) => {
                super::super::commands::handle_swarm_prompt_command(self, "/swarm-prompt");
                true
            }
            Some(SwarmPanelAction::Exit) => {
                self.swarm_panel_focused = false;
                self.swarm_panel_full_page = false;
                true
            }
            None => false,
        }
    }
}

impl App {
    /// Open the currently selected swarm agent's session in a new terminal
    /// window (pop-out), reusing the resume-in-new-terminal launcher.
    pub(crate) fn pop_out_selected_swarm_agent(&mut self) {
        let members = self.inline_swarm_members();
        if members.is_empty() {
            self.set_status_notice("No swarm agents to open");
            return;
        }
        let order =
            crate::alphacode_tui::tui::info_widget::swarm_gallery::members_display_order(&members);
        let idx = self.swarm_panel_selected.min(order.len().saturating_sub(1));
        let Some(session_id) = order.get(idx).cloned() else {
            self.set_status_notice("No swarm agent selected");
            return;
        };
        let label = members
            .iter()
            .find(|m| m.session_id == session_id)
            .and_then(|m| m.friendly_name.clone())
            .unwrap_or_else(|| session_id.chars().take(8).collect());

        let exe = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("alphacode"));
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        match crate::alphacode_app_core::session_launch::spawn_resume_in_new_terminal(
            &exe,
            &session_id,
            &cwd,
        ) {
            Ok(true) => self.set_status_notice(format!("Opened {label} in a new window")),
            Ok(false) => self.set_status_notice(format!(
                "Could not open a terminal for {label} (no emulator found)"
            )),
            Err(e) => self.set_status_notice(format!("Failed to open {label}: {e}")),
        }
    }
}

/// What a key press should do while the swarm panel is focused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SwarmPanelAction {
    SelectNext,
    SelectPrev,
    PopOut,
    OpenPrompt,
    Exit,
}

/// Map a key to a focused-swarm-panel action.
///
/// Deliberately narrow: the focused panel must NOT swallow plain typing (the
/// user may keep writing into the chat input while glancing at agents), so
/// only Esc and Alt-chords are claimed:
/// - Alt+↑ / Alt+↓ (also Alt+k / Alt+j): move the selection
/// - Alt+o / Alt+Enter: pop the selected agent out to a terminal
/// - Alt+Shift+p: open the active swarm routing prompt in the editor
/// - Esc: exit the panel
pub(crate) fn swarm_panel_action_for_key(
    code: crossterm::event::KeyCode,
    modifiers: crossterm::event::KeyModifiers,
) -> Option<SwarmPanelAction> {
    use crossterm::event::{KeyCode, KeyModifiers};
    if code == KeyCode::Esc && modifiers.is_empty() {
        return Some(SwarmPanelAction::Exit);
    }
    let alt = modifiers.contains(KeyModifiers::ALT);
    // macOS Option+letter often arrives as a transformed glyph with no ALT
    // modifier; normalize through the shared shortcut helper.
    let macos_letter =
        crate::alphacode_tui::tui::keybind::shortcut_char_for_macos_option_key(code, modifiers);
    match code {
        KeyCode::Down | KeyCode::Char('j') if alt => Some(SwarmPanelAction::SelectNext),
        KeyCode::Up | KeyCode::Char('k') if alt => Some(SwarmPanelAction::SelectPrev),
        KeyCode::Char('o') | KeyCode::Enter if alt => Some(SwarmPanelAction::PopOut),
        KeyCode::Char('P') if alt => Some(SwarmPanelAction::OpenPrompt),
        KeyCode::Char('p') if alt && modifiers.contains(KeyModifiers::SHIFT) => {
            Some(SwarmPanelAction::OpenPrompt)
        }
        _ => match macos_letter {
            Some('j') => Some(SwarmPanelAction::SelectNext),
            Some('k') => Some(SwarmPanelAction::SelectPrev),
            Some('o') => Some(SwarmPanelAction::PopOut),
            _ => None,
        },
    }
}

/// Restrict swarm members to the descendants `self_id` actually spawned: every
/// member whose `report_back_to_session_id` chain reaches `self_id`, *excluding*
/// `self_id` itself.
///
/// This keeps the inline swarm strip scoped to the agents a session manages,
/// without listing the viewing session as one of "its" agents and without
/// showing unrelated members that merely share the swarm (e.g. other sessions in
/// the same repository).
///
/// Returns empty when the session has not spawned anyone, which the caller uses
/// to hide the strip entirely.
pub(crate) fn filter_inline_swarm_subtree(
    members: &[crate::protocol::SwarmMemberStatus],
    self_id: &str,
) -> Vec<crate::protocol::SwarmMemberStatus> {
    use std::collections::{HashMap, HashSet};

    // Build the parent -> children index once, then walk outward from this
    // session. The previous implementation rebuilt a cycle-detection HashSet
    // while walking the parent chain for every member, on every frame. Large,
    // long-lived swarms made that input render path needlessly expensive.
    let mut children_by_parent: HashMap<&str, Vec<&str>> = HashMap::new();
    for member in members {
        if let Some(parent) = member.report_back_to_session_id.as_deref() {
            children_by_parent
                .entry(parent)
                .or_default()
                .push(member.session_id.as_str());
        }
    }

    let mut descendants: HashSet<&str> = HashSet::new();
    let mut pending = vec![self_id];
    while let Some(parent) = pending.pop() {
        let Some(children) = children_by_parent.get(parent) else {
            continue;
        };
        for &child in children {
            // This both excludes cycles and ensures each subtree node is
            // expanded at most once.
            if child != self_id && descendants.insert(child) {
                pending.push(child);
            }
        }
    }

    members
        .iter()
        .filter(|m| descendants.contains(m.session_id.as_str()))
        .cloned()
        .collect()
}
