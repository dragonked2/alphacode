use super::*;
use crate::alphacode_tui::tui::core;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Copy)]
struct RegisteredCommand {
    name: &'static str,
    help: &'static str,
    hidden: bool,
    /// True only when the desktop GUI backend implements this command
    /// (`src/cli/gui/slash_commands.rs`). The GUI advertises exactly the
    /// flagged set; everything else stays TUI-only instead of being sent
    /// to the model as prompt text.
    gui: bool,
}

impl RegisteredCommand {
    const fn public(name: &'static str, help: &'static str) -> Self {
        Self {
            name,
            help,
            hidden: false,
            gui: false,
        }
    }

    const fn remote(name: &'static str, help: &'static str) -> Self {
        Self {
            name,
            help,
            hidden: false,
            gui: false,
        }
    }

    /// Mark a command as implemented by the GUI backend.
    const fn gui(mut self) -> Self {
        self.gui = true;
        self
    }

    const fn hidden(name: &'static str, help: &'static str) -> Self {
        Self {
            name,
            help,
            hidden: true,
            gui: false,
        }
    }
}

const REGISTERED_COMMANDS: &[RegisteredCommand] = &[
    RegisteredCommand::public(
        "/add",
        "Import a skill file or local plugin; browse the current directory",
    ),
    RegisteredCommand::public("/help", "Show help and keyboard shortcuts"),
    RegisteredCommand::public("/?", "Show help and keyboard shortcuts"),
    RegisteredCommand::public("/commands", "Alias for /help"),
    RegisteredCommand::public("/find", "Find text in the transcript"),
    RegisteredCommand::public("/search", "Alias for /find"),
    RegisteredCommand::public("/model", "List or switch models").gui(),
    RegisteredCommand::public("/models", "Alias for /model"),
    RegisteredCommand::public(
        "/set model",
        "Switch model (e.g. /set model qwen/qwen3.8-max-free)",
    ),
    RegisteredCommand::public(
        "/provider-test-coverage",
        "Show live-test evidence for the current provider/model",
    ),
    RegisteredCommand::public(
        "/engagement",
        "Show scoped security-assessment progress, budgets, blockers, and next lead",
    ),
    RegisteredCommand::hidden("/model-status", "Alias for /provider-test-coverage"),
    RegisteredCommand::public("/refresh-model-list", "Refresh provider model catalogs"),
    RegisteredCommand::public("/agents", "Configure models for agent roles").gui(),
    RegisteredCommand::public(
        "/swarm-prompt",
        "Open the active swarm routing prompt in your editor",
    ),
    RegisteredCommand::public("/subagent", "Launch a subagent manually"),
    RegisteredCommand::public(
        "/mode",
        "Show or set permission mode: plan, build, ask, auto",
    )
    .gui(),
    RegisteredCommand::public("/agent", "List or run a custom agent (.alphacode/agents)").gui(),
    RegisteredCommand::public("/observe", "Show the latest tool context in the side panel"),
    RegisteredCommand::public("/todos", "Show the session todo list as a card in the chat").gui(),
    RegisteredCommand::hidden("/todo", "Alias for /todos"),
    RegisteredCommand::public("/goal", "Show or set the session goal").gui(),
    RegisteredCommand::public("/undo", "Undo the last turn (conversation and files)").gui(),
    RegisteredCommand::public("/splitview", "Mirror the current chat in the side panel"),
    RegisteredCommand::public("/split-view", "Alias for /splitview"),
    RegisteredCommand::public("/btw", "Ask a side question in the side panel"),
    RegisteredCommand::public("/ssh", "Connect to a remote machine using system SSH"),
    RegisteredCommand::public("/git", "Show git status for the session working directory").gui(),
    RegisteredCommand::public("/colors", "List, configure, and score every TUI color"),
    RegisteredCommand::hidden("/color", "Alias for /colors"),
    RegisteredCommand::public("/theme", "Pick a built-in color theme"),
    RegisteredCommand::public("/hotkeys", "List hotkeys with your personal usage"),
    RegisteredCommand::public("/terminal-setup", "Fix Shift+Enter newlines"),
    RegisteredCommand::public("/commit", "Make logical commits from current changes"),
    RegisteredCommand::public(
        "/commit-push",
        "Make logical commits from current changes, then push",
    ),
    RegisteredCommand::hidden("/commit-and-push", "Alias for /commit-push"),
    RegisteredCommand::public(
        "/fast-release",
        "Publish Linux immediately from the warm selfdev cache; CI adds other platforms",
    ),
    RegisteredCommand::public("/remote", "Reach this session from another machine"),
    RegisteredCommand::public(
        "/remote-release",
        "Push the release tag immediately; CI builds and publishes every platform",
    ),
    RegisteredCommand::hidden("/cut-release", "Alias for /fast-release"),
    RegisteredCommand::hidden("/commit-push-release", "Alias for /cut-release"),
    RegisteredCommand::public(
        "/triage",
        "Triage new GitHub issues and autonomously fix the safe ones",
    ),
    RegisteredCommand::public("/transcript", "Open the current session transcript file"),
    RegisteredCommand::public("/subagent-model", "Show/change subagent model policy"),
    RegisteredCommand::public("/autoreview", "Show/toggle automatic end-of-turn review"),
    RegisteredCommand::public("/autojudge", "Show/toggle automatic end-of-turn judging"),
    RegisteredCommand::public("/review", "Launch a one-shot headed review session"),
    RegisteredCommand::public("/judge", "Launch a one-shot headed judge session"),
    RegisteredCommand::public("/effort", crate::alphacode_tui::tui::keybind::EFFORT_HELP),
    RegisteredCommand::public("/fast", "Toggle fast mode"),
    RegisteredCommand::public("/transport", "Show/change connection transport"),
    RegisteredCommand::public("/alignment", "Show/change default text alignment"),
    RegisteredCommand::public(
        "/compact-notifications",
        "Show/toggle single-line swarm/file-activity notifications",
    ),
    RegisteredCommand::public(
        "/show-alphagrep-output",
        "Show/toggle full alphagrep search output inline in chat",
    ),
    RegisteredCommand::public(
        "/tool-call-details",
        "Show/toggle dimmed technical details on tool rows with an intent",
    ),
    RegisteredCommand::public(
        "/thinking-display",
        "Show/hide the model's thinking text (off/full/current)",
    ),
    RegisteredCommand::hidden("/thinking", "Alias for /thinking-display"),
    RegisteredCommand::hidden("/reasoning", "Alias for /thinking-display"),
    RegisteredCommand::public("/cancel", "Cancel the current prompt or operation"),
    RegisteredCommand::public("/copy", "Copy the entire session to clipboard").gui(),
    RegisteredCommand::public("/clear", "Clear conversation history").gui(),
    RegisteredCommand::public("/cls", "Clear the view only, keeping context (Ctrl+L)").gui(),
    RegisteredCommand::hidden("/clear-view", "Alias for /cls"),
    RegisteredCommand::public("/rewind", "Rewind conversation to previous message").gui(),
    RegisteredCommand::public("/poke", "Poke model to resume with incomplete todos").gui(),
    RegisteredCommand::public("/plan", "Create a plan-only response as a plan card").gui(),
    RegisteredCommand::public("/improve", "Autonomously improve the repository").gui(),
    RegisteredCommand::public("/refactor", "Run a safe refactor loop").gui(),
    RegisteredCommand::public("/compact", "Compact context").gui(),
    RegisteredCommand::public("/fix", "Recover when the model cannot continue").gui(),
    RegisteredCommand::public("/dictate", "Run configured external dictation command"),
    RegisteredCommand::public("/dictation", "Alias for /dictate"),
    RegisteredCommand::public("/memory", "Toggle memory feature").gui(),
    RegisteredCommand::public("/test", "Verify a claim/current changes with layered tests").gui(),
    RegisteredCommand::public(
        "/initiatives",
        "Open initiatives overview / resume tracked initiatives",
    ),
    RegisteredCommand::public("/goals", "Legacy alias for /initiatives"),
    RegisteredCommand::public("/swarm", "Toggle swarm feature"),
    RegisteredCommand::public("/overnight", "Run a supervised overnight coordinator"),
    RegisteredCommand::public("/context", "Show the full session context snapshot").gui(),
    RegisteredCommand::public(
        "/skills",
        "Show loaded skills and alphacode-endorsed recommendations",
    )
    .gui(),
    RegisteredCommand::public("/version", "Show current version"),
    RegisteredCommand::public("/changelog", "Show recent changes in this build"),
    RegisteredCommand::public("/info", "Show session info and tokens").gui(),
    RegisteredCommand::public("/usage", "Show connected provider usage limits").gui(),
    RegisteredCommand::public(
        "/productivity",
        "Generate a shareable usage report + dashboard image",
    ),
    RegisteredCommand::public("/wrapped", "Alias for /productivity"),
    RegisteredCommand::public("/feedback", "Send feedback about alphacode"),
    RegisteredCommand::public("/telemetry", "Show or change what alphacode sends"),
    RegisteredCommand::public("/support", "Email support with diagnostics prefilled"),
    RegisteredCommand::public("/subscription", "Show alphacode subscription status"),
    RegisteredCommand::public("/subscribe", "Why and how to subscribe to alphacode"),
    RegisteredCommand::public("/config", "Show or edit configuration").gui(),
    RegisteredCommand::public("/mcp", "Open MCP server configuration for editing"),
    RegisteredCommand::public("/log", "Mark the current location in the alphacode logs"),
    RegisteredCommand::public(
        "/keys",
        "Show keybinding conflicts with your terminal and OS (/keys refresh to rescan)",
    ),
    RegisteredCommand::hidden("/keybindings", "Alias for /keys"),
    RegisteredCommand::public(
        "/diff",
        "Cycle or set diff display mode (off/inline/full/pinned/file)",
    )
    .gui(),
    RegisteredCommand::public(
        "/onboarding-preview",
        "Preview the first-run onboarding screen",
    ),
    RegisteredCommand::public(
        "/onboarding-sim",
        "Walk through every first-run onboarding screen (Alt+5 reset, Cmd+5 toggle)",
    ),
    RegisteredCommand::public("/reload", "Reload into newest available binary"),
    RegisteredCommand::public("/restart", "Restart with current binary"),
    RegisteredCommand::public("/rebuild", "Background rebuild and auto reload"),
    RegisteredCommand::public("/selfdev", "Open a new self-dev alphacode session"),
    RegisteredCommand::public("/update", "Background update and auto reload"),
    RegisteredCommand::public("/resume", "Open session picker"),
    RegisteredCommand::public("/sessions", "Alias for /resume"),
    RegisteredCommand::public("/session", "Alias for /resume"),
    RegisteredCommand::public("/active", "Manage live sessions (working vs ready)"),
    RegisteredCommand::public("/catchup", "Open Catch Up picker"),
    RegisteredCommand::public("/back", "Return to the previous Catch Up session"),
    RegisteredCommand::public("/save", "Bookmark session for easy access"),
    RegisteredCommand::public("/unsave", "Remove bookmark from session"),
    RegisteredCommand::public("/rename", "Rename current session"),
    RegisteredCommand::public("/fork", "Fork session into a new window (optional prompt)").gui(),
    RegisteredCommand::hidden("/split", "Alias for /fork"),
    RegisteredCommand::public("/transfer", "Compact context into a fresh handoff session").gui(),
    RegisteredCommand::public("/workspace", "Niri-style session workspace"),
    RegisteredCommand::public("/quit", "Exit alphacode"),
    RegisteredCommand::public("/auth", "Show authentication status"),
    RegisteredCommand::public("/login", "Login to a provider"),
    RegisteredCommand::public("/logout", "Log out of a provider"),
    RegisteredCommand::public("/account", "Open the combined account picker"),
    RegisteredCommand::public("/accounts", "Alias for /account"),
    RegisteredCommand::public("/cache", "Show cache stats or set cache TTL"),
    RegisteredCommand::public("/debug-visual", "Toggle visual debug overlay"),
    RegisteredCommand::public("/screenshot-mode", "Toggle screenshot capture mode"),
    RegisteredCommand::public("/screenshot", "Capture a screenshot debug state"),
    RegisteredCommand::public("/record", "Record a demo capture"),
    RegisteredCommand::remote("/client-reload", "Force reload client binary"),
    RegisteredCommand::remote("/server-reload", "Force reload server binary"),
    RegisteredCommand::remote(
        "/continue",
        "Continue every interrupted live session that would auto-resume",
    ),
    RegisteredCommand::remote("/resumeall", "Alias for /continue"),
    RegisteredCommand::hidden("/resume-all", "Alias for /continue"),
    RegisteredCommand::hidden("/z", "Secret premium-mode command"),
    RegisteredCommand::hidden("/zz", "Secret premium-mode command"),
    RegisteredCommand::hidden("/zzz", "Secret premium-mode command"),
    RegisteredCommand::hidden("/zstatus", "Secret premium-mode status command"),
];

/// Every non-hidden slash command with its one-line description, in
/// registration order. The `/help` overlay uses this to list commands its
/// hand-written sections have not covered, so a newly registered command can
/// never be invisible to users.
pub(crate) fn registered_command_entries() -> impl Iterator<Item = (&'static str, &'static str)> {
    REGISTERED_COMMANDS
        .iter()
        .filter(|command| !command.hidden)
        .map(|command| (command.name, command.help))
}

/// Slash commands the desktop GUI backend actually implements, in
/// registration order. This is the only set the GUI may advertise.
pub(crate) fn registered_gui_command_entries() -> impl Iterator<Item = (&'static str, &'static str)>
{
    REGISTERED_COMMANDS
        .iter()
        .filter(|command| command.gui && !command.hidden)
        .map(|command| (command.name, command.help))
}

impl App {
    /// Find word boundary going backward (for Ctrl+W, Alt+B)
    pub(super) fn find_word_boundary_back(&self) -> usize {
        if self.cursor_pos == 0 {
            return 0;
        }
        let mut pos = self.cursor_pos;

        // Move back one char
        pos = core::prev_grapheme_boundary(&self.input, pos);

        // Skip trailing whitespace
        while pos > 0 {
            let ch = self.input[pos..].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            pos = core::prev_grapheme_boundary(&self.input, pos);
        }

        // Skip word characters
        while pos > 0 {
            let prev = core::prev_grapheme_boundary(&self.input, pos);
            let ch = self.input[prev..].chars().next().unwrap_or(' ');
            if ch.is_whitespace() {
                break;
            }
            pos = prev;
        }

        pos
    }

    /// Find word boundary going forward (for Alt+F, Alt+D)
    pub(super) fn find_word_boundary_forward(&self) -> usize {
        let len = self.input.len();
        if self.cursor_pos >= len {
            return len;
        }
        let mut pos = self.cursor_pos;

        // Skip current word
        while pos < len {
            let ch = self.input[pos..].chars().next().unwrap_or(' ');
            if ch.is_whitespace() {
                break;
            }
            pos = core::next_grapheme_boundary(&self.input, pos);
        }

        // Skip whitespace
        while pos < len {
            let ch = self.input[pos..].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            pos = core::next_grapheme_boundary(&self.input, pos);
        }

        pos
    }

    pub fn input(&self) -> &str {
        &self.input
    }

    #[cfg(test)]
    pub(crate) fn set_input_for_test(&mut self, input: impl Into<String>) {
        self.input = input.into();
        self.cursor_pos = self.input.len();
    }

    /// The `@`-mention token the caret currently sits in, if any.
    pub(super) fn active_mention(&self) -> Option<super::path_suggest::MentionToken> {
        super::path_suggest::mention_at(&self.input, self.cursor_pos)
    }

    /// Get command suggestions based on current input
    pub fn command_suggestions(&self) -> Vec<(String, &'static str)> {
        // Plain chat cannot open either palette. Avoid copying the draft into
        // the per-frame memo and comparing that copy on every layout pass.
        if !self.input.trim_start().starts_with('/') && !self.input.contains('@') {
            self.command_suggestions_mention.borrow_mut().take();
            return Vec::new();
        }
        // Read up to eight times per frame; recomputing each time re-ranks
        // every registered command and skill (and can touch disk for some
        // prefixes). Memoize on the exact input plus the guard state the
        // branches below consult, so any transition still recomputes.
        let signature = self.command_suggestions_signature();
        let epoch = self.command_suggestions_epoch.get();
        if let Some(cache) = self.command_suggestions_cache.borrow().as_ref()
            && cache.epoch == epoch
            && cache.signature == signature
            && cache.input == self.input
        {
            return cache.suggestions.clone();
        }

        let suggestions = self.command_suggestions_uncached(&signature);
        *self.command_suggestions_cache.borrow_mut() = Some(CommandSuggestionsCache {
            input: self.input.clone(),
            signature,
            epoch,
            suggestions: suggestions.clone(),
        });
        suggestions
    }

    /// Check whether the current input has suggestions without cloning the
    /// cached labels. Render and input gates call this several times per frame.
    pub(crate) fn has_command_suggestions(&self) -> bool {
        if !self.input.trim_start().starts_with('/') && !self.input.contains('@') {
            return false;
        }
        let signature = self.command_suggestions_signature();
        let epoch = self.command_suggestions_epoch.get();
        if let Some(cache) = self.command_suggestions_cache.borrow().as_ref()
            && cache.epoch == epoch
            && cache.signature == signature
            && cache.input == self.input
        {
            return !cache.suggestions.is_empty();
        }
        !self.command_suggestions().is_empty()
    }

    /// Advance the suggestion memo epoch, invalidating it. Called once per
    /// rendered frame so the memo only ever collapses reads *within* a frame
    /// and never serves data that predates a state change.
    pub(crate) fn advance_command_suggestions_epoch(&self) {
        self.command_suggestions_epoch
            .set(self.command_suggestions_epoch.get().wrapping_add(1));
    }

    /// Snapshot the non-input state that `command_suggestions` branches on
    /// before consulting the input buffer.
    pub(super) fn command_suggestions_signature(&self) -> CommandSuggestionsSignature {
        CommandSuggestionsSignature {
            pending_login: self.pending_login.is_some(),
            pending_account_input: self.pending_account_input.is_some(),
            pending_ssh_remote_name: self.pending_ssh_remote_name.is_some(),
            inline_preview_kind: self
                .inline_interactive_state
                .as_ref()
                .filter(|picker| picker.preview)
                .map(|picker| picker.kind),
        }
    }

    /// Uncached body of [`Self::command_suggestions`].
    pub(super) fn command_suggestions_uncached(
        &self,
        signature: &CommandSuggestionsSignature,
    ) -> Vec<(String, &'static str)> {
        // An `@`-mention is a file reference, not a command: the path palette
        // takes over the whole popup.
        if let Some(mention) = self.active_mention() {
            if matches!(
                &self.dismissed_suggestion,
                Some(DismissedComposerSuggestion::Mention(dismissed)) if *dismissed == mention
            ) {
                self.command_suggestions_mention.borrow_mut().take();
                return Vec::new();
            }
            let suggestions = super::path_suggest::candidates(mention.fragment())
                .into_iter()
                .map(|candidate| {
                    (
                        super::path_suggest::label(&candidate),
                        super::path_suggest::description(&candidate),
                    )
                })
                .collect();
            // Remember which token the list was built from. Accepting a path
            // replaces that token; re-deriving it from the caret at
            // acceptance time would destroy the whole draft if the caret had
            // moved out of the mention in the meantime.
            *self.command_suggestions_mention.borrow_mut() = Some(mention);
            return suggestions;
        }
        *self.command_suggestions_mention.borrow_mut() = None;

        if let Some(DismissedComposerSuggestion::Command(prefix)) = &self.dismissed_suggestion
            && let Some(token) = crate::alphacode_tui::tui::composer_token::slash_token(&self.input)
            && token.starts_with(prefix.as_str())
        {
            return Vec::new();
        }

        // While an interactive prompt is waiting for typed input (API key,
        // OAuth callback, account label, SSH target), the composer is an
        // answer box, not a command line. Rendering the full command palette
        // there is misleading (issue #496): the only command those prompts
        // advertise is /cancel, so suggest exactly that and nothing else.
        if signature.pending_login
            || signature.pending_account_input
            || signature.pending_ssh_remote_name
        {
            let input = self.input.trim_start();
            let typed = input.trim_end();
            if !typed.is_empty() && typed.starts_with('/') && "/cancel".starts_with(typed) {
                return vec![("/cancel".into(), "Cancel the pending prompt")];
            }
            return Vec::new();
        }

        // While an inline picker preview is open for the command being typed,
        // the picker itself is the suggestion surface. Rendering the textual
        // suggestion list underneath would duplicate it (and its rows are not
        // arrow-navigable anyway, since the preview claims Up/Down first).
        if let Some(kind) = signature.inline_preview_kind {
            let input = self.input.trim_start();
            let suppress = match kind {
                crate::alphacode_tui::tui::PickerKind::Model => {
                    input.starts_with("/model") || input.starts_with("/models")
                }
                crate::alphacode_tui::tui::PickerKind::Login => input.starts_with("/login"),
                _ => false,
            };
            if suppress {
                return Vec::new();
            }
        }
        self.get_suggestions_for(&self.input)
    }

    fn clamp_command_suggestion_selection(&mut self) -> Vec<(String, &'static str)> {
        let suggestions = self.command_suggestions();
        if suggestions.is_empty() {
            self.command_suggestion_selected = 0;
        } else {
            self.command_suggestion_selected = self
                .command_suggestion_selected
                .min(suggestions.len().saturating_sub(1));
        }
        suggestions
    }

    pub(super) fn move_command_suggestion_selection(&mut self, delta: i32) -> bool {
        let suggestions = self.clamp_command_suggestion_selection();
        if suggestions.is_empty() {
            return false;
        }

        let len = suggestions.len() as i32;
        let selected = self.command_suggestion_selected as i32;
        self.command_suggestion_selected = (selected + delta).rem_euclid(len) as usize;
        true
    }

    fn arrow_modifiers_allow_command_suggestion_navigation(modifiers: KeyModifiers) -> bool {
        !modifiers.intersects(
            KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER | KeyModifiers::HYPER,
        )
    }

    pub(super) fn handle_command_suggestion_key(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
    ) -> bool {
        if !self.has_command_suggestions() {
            return false;
        }

        match code {
            KeyCode::Down
                if Self::arrow_modifiers_allow_command_suggestion_navigation(modifiers) =>
            {
                self.move_command_suggestion_selection(1)
            }
            KeyCode::Up if Self::arrow_modifiers_allow_command_suggestion_navigation(modifiers) => {
                self.move_command_suggestion_selection(-1)
            }
            KeyCode::Char('j') if modifiers.contains(KeyModifiers::CONTROL) => {
                self.move_command_suggestion_selection(1)
            }
            KeyCode::Char('k') if modifiers.contains(KeyModifiers::CONTROL) => {
                self.move_command_suggestion_selection(-1)
            }
            KeyCode::Enter if modifiers.is_empty() => self.accept_selected_command_suggestion(),
            // `Esc` closes the popup without touching the draft. The palette is
            // an overlay, so the layered-escape contract applies: the first
            // `Esc` dismisses it, a second `Esc` clears the composer.
            KeyCode::Esc if modifiers.is_empty() => self.dismiss_command_suggestions(),
            _ => false,
        }
    }

    /// Dismiss suggestions for the token currently being typed.
    ///
    /// The draft is deliberately left intact: the popup is an overlay, and an
    /// overlay must never eat the text the user typed. The dismissal is
    /// scoped to the token that was open, so typing a different token
    /// reopens the palette right away.
    pub(super) fn dismiss_command_suggestions(&mut self) -> bool {
        let mention = self.command_suggestions_mention.borrow_mut().take();
        let dismissed = if let Some(mention) = mention {
            DismissedComposerSuggestion::Mention(mention)
        } else {
            let Some(token) = crate::alphacode_tui::tui::composer_token::slash_token(&self.input)
            else {
                return false;
            };
            DismissedComposerSuggestion::Command(token.to_string())
        };
        self.dismissed_suggestion = Some(dismissed);
        self.reset_tab_completion();
        // Drop the per-frame suggestion memo so the rest of this frame draws
        // the dismissed state instead of the stale popup.
        *self.command_suggestions_cache.borrow_mut() = None;
        true
    }

    pub(super) fn clear_suggestion_dismissal(&mut self) {
        if self.dismissed_suggestion.take().is_some() {
            *self.command_suggestions_cache.get_mut() = None;
        }
    }

    pub(super) fn accept_selected_command_suggestion(&mut self) -> bool {
        let suggestions = self.clamp_command_suggestion_selection();
        let Some((cmd, description)) = suggestions.get(self.command_suggestion_selected).cloned()
        else {
            return false;
        };
        if cmd == self.input.trim() {
            return false;
        }

        // A path mention replaces only the `@token` it came from; the rest of
        // the draft ("please review @src/ma and fix the bug") has to survive.
        let mention = self.command_suggestions_mention.borrow().clone();
        if let Some(mention) = mention {
            return self.replace_mention_with(&mention, &cmd);
        }

        // A skill suggestion is an action, not a command draft. Activate it
        // when selected so the slash token does not linger in the composer and
        // the next prompt is immediately written with the skill instructions.
        let is_skill = description == "Activate skill"
            && crate::alphacode_tui::tui::app::input::parse_dropped_paths(&cmd).is_none()
            && self
                .current_skills_snapshot()
                .resolve_invocation(&cmd)
                .is_some();

        self.remember_input_undo_state();
        self.input = cmd;
        self.pasted_contents.clear();
        self.clear_input_selection();
        self.cursor_pos = self.input.len();
        self.tab_completion_state = None;
        self.command_suggestion_selected = 0;
        if is_skill {
            self.submit_input();
        } else {
            self.sync_model_picker_preview_from_input();
        }
        true
    }

    /// Replace the `@`-mention token with `replacement`, keeping the rest of
    /// the draft intact and leaving the caret after the inserted text.
    fn replace_mention_with(
        &mut self,
        mention: &super::path_suggest::MentionToken,
        replacement: &str,
    ) -> bool {
        let start = mention.start.min(self.input.len());
        let end = (start + mention.text.len()).min(self.input.len());
        if !self.input.is_char_boundary(start) || !self.input.is_char_boundary(end) {
            return false;
        }
        self.remember_input_undo_state();
        self.replace_input_range(start..end, replacement);
        self.clear_input_selection();
        self.cursor_pos = start + replacement.len();
        self.reset_tab_completion();
        self.sync_model_picker_preview_from_input();
        true
    }

    /// Whether to show the dedicated first-run onboarding welcome screen
    /// (gray telemetry header, prominent donut, welcome text, login prompt).
    ///
    /// This is true exactly when the empty screen is showing onboarding
    /// suggestion prompts (brand-new install / unauthenticated / new user) so
    /// the welcome layout and the suggestions stay in sync.
    pub fn onboarding_welcome_active(&self) -> bool {
        if self.onboarding_preview_mode {
            return true;
        }
        // While the guided onboarding flow is driving the pre-suggestion phases
        // (model select / continue prompt), keep the welcome screen up even
        // though the server may have pushed scaffolding messages. The flow
        // renders its own body via `onboarding_welcome_kind()`.
        if self.onboarding_flow_drives_welcome() {
            return true;
        }
        if !self.display_messages.is_empty() || self.is_processing {
            return false;
        }
        !self.suggestion_prompts().is_empty()
    }

    /// What the onboarding welcome screen should render in its body, driven by
    /// the active guided flow phase. Defaults to the starter suggestion cards.
    pub fn onboarding_welcome_kind(&self) -> crate::alphacode_tui::tui::OnboardingWelcomeKind {
        use crate::alphacode_tui::tui::OnboardingWelcomeKind;
        use crate::alphacode_tui::tui::app::onboarding_flow::{
            OnboardingPhase, SummaryPill, TelemetryLevel,
        };
        match self.onboarding_phase() {
            Some(OnboardingPhase::Login { import }) => {
                let prompt = import.as_ref().map(|review| {
                    let rows = review
                        .candidates
                        .iter()
                        .enumerate()
                        .map(|(i, candidate)| crate::alphacode_tui::tui::LoginImportRow {
                            provider_summary: candidate.provider_summary().to_string(),
                            source_name: candidate.source_name().to_string(),
                            checked: review.checked.get(i).copied().unwrap_or(false),
                        })
                        .collect();
                    crate::alphacode_tui::tui::LoginImportPrompt {
                        rows,
                        cursor: review.cursor,
                        continue_focused: review.continue_focused,
                        choosing: review.choosing,
                        summary_pill: match review.summary_pill {
                            SummaryPill::Continue => {
                                crate::alphacode_tui::tui::ImportSummaryPill::Continue
                            }
                            SummaryPill::ImportLess => {
                                crate::alphacode_tui::tui::ImportSummaryPill::ImportLess
                            }
                            SummaryPill::Telemetry => {
                                crate::alphacode_tui::tui::ImportSummaryPill::Telemetry
                            }
                        },
                        telemetry: review.telemetry.map(|level| match level {
                            TelemetryLevel::Everything => {
                                crate::alphacode_tui::tui::TelemetryChoice::Everything
                            }
                            TelemetryLevel::NoContent => {
                                crate::alphacode_tui::tui::TelemetryChoice::NoContent
                            }
                            TelemetryLevel::Nothing => {
                                crate::alphacode_tui::tui::TelemetryChoice::Nothing
                            }
                        }),
                        telemetry_env_forced_off: crate::telemetry::opt_out_forced_by_env(),
                        checked_count: review.checked_count(),
                        seconds_left: review.seconds_remaining(),
                    }
                });
                OnboardingWelcomeKind::Login {
                    import: prompt,
                    importing: self.onboarding_import_in_progress.is_some(),
                    error: self.onboarding_import_error.clone(),
                    // Only offer the agent-repair option on the failure screen,
                    // and only when we can name an agent the user recently used.
                    repair_agent_label: self.onboarding_import_error.as_ref().and_then(|_| {
                        crate::alphacode_tui::tui::app::onboarding_repair::detect_preferred_repair_agent()
                            .map(|a| a.label().to_string())
                    }),
                }
            }
            Some(OnboardingPhase::LoginOpenAi { yes_highlighted }) => {
                OnboardingWelcomeKind::LoginOpenAi {
                    yes_highlighted: *yes_highlighted,
                }
            }
            Some(OnboardingPhase::ModelSelect) => OnboardingWelcomeKind::Suggestions,
            Some(OnboardingPhase::ContinuePrompt {
                cli,
                yes_highlighted,
                shown_at,
            }) => {
                let total =
                    crate::alphacode_tui::tui::app::onboarding_flow::DECISION_TIMEOUT.as_secs();
                let seconds_left = total.saturating_sub(shown_at.elapsed().as_secs());
                OnboardingWelcomeKind::ContinuePrompt {
                    cli_label: cli.label().to_string(),
                    yes_highlighted: *yes_highlighted,
                    seconds_left,
                }
            }
            _ => OnboardingWelcomeKind::Suggestions,
        }
    }

    /// Whether the guided onboarding flow is in a phase that should take over
    /// the welcome screen body (login, OpenAI-login prompt, or continue prompt).
    /// The transcript-pick phase uses the session-picker overlay instead, and
    /// the suggestions phase is the default welcome body.
    fn onboarding_flow_drives_welcome(&self) -> bool {
        use crate::alphacode_tui::tui::app::onboarding_flow::OnboardingPhase;
        matches!(
            self.onboarding_phase(),
            Some(OnboardingPhase::Login { .. })
                | Some(OnboardingPhase::LoginOpenAi { .. })
                | Some(OnboardingPhase::ContinuePrompt { .. })
        )
    }

    /// Get suggestion prompts for new users on the initial empty screen.
    /// Returns (label, prompt_text) pairs. Empty once user is experienced or not authenticated.
    ///
    /// Note: as of the "go straight to the session" UX change, the natural
    /// welcome screen is suppressed — the TUI now opens directly into an
    /// empty chat with a polished input prompt. Login still happens through
    /// the command palette (`/login`) or via the auth flow, not via a
    /// blocking welcome card. This hook stays in place so internal flows
    /// (onboarding simulator, guided flow phases) that probe the suggestion
    /// list still see a consistent answer.
    pub fn suggestion_prompts(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    /// Autocomplete current input - cycles through suggestions on repeated Tab
    pub fn autocomplete(&mut self) -> bool {
        // `Tab` is an explicit "I want completions" gesture, so it reopens a
        // palette the user dismissed with `Esc`.
        self.clear_suggestion_dismissal();

        // A path mention is completed in place: the `@token` is replaced and
        // the rest of the draft is left alone.
        if let Some(mention) = self.active_mention() {
            return self.autocomplete_mention(&mention);
        }

        // Check if we're continuing a tab cycle from a previous base.
        // Compute only the suggestion list this Tab actually needs: the
        // old order ranked the full candidate set for the current input
        // and then again for the cycle base on every Tab.
        if let Some((ref base, idx)) = self.tab_completion_state.clone() {
            let base_suggestions = self.get_suggestions_for(base);

            // If current input is in base suggestions AND there are multiple options, continue cycling
            if base_suggestions.len() > 1
                && base_suggestions.iter().any(|(cmd, _)| cmd == &self.input)
            {
                let next_index = (idx + 1) % base_suggestions.len();
                let (cmd, _) = &base_suggestions[next_index];
                self.remember_input_undo_state();
                self.input = cmd.clone();
                self.pasted_contents.clear();
                self.clear_input_selection();
                self.cursor_pos = self.input.len();
                self.tab_completion_state = Some((base.clone(), next_index));
                self.sync_model_picker_preview_from_input();
                return true;
            }
            // Otherwise, fall through to start a new cycle with current input
        }

        let current_suggestions = self.get_suggestions_for(&self.input);

        // Start fresh cycle with current input
        if current_suggestions.is_empty() {
            self.tab_completion_state = None;
            return false;
        }

        // If only one suggestion and it matches exactly, add trailing space for commands
        // that accept arguments, then we're done
        if current_suggestions.len() == 1 && current_suggestions[0].0 == self.input {
            if !self.input.ends_with(' ') && Self::command_accepts_args(&self.input) {
                self.remember_input_undo_state();
                self.input.push(' ');
                self.cursor_pos = self.input.len();
                self.sync_model_picker_preview_from_input();
                return true;
            }
            self.tab_completion_state = None;
            return false;
        }

        // Apply first suggestion and start tracking the cycle
        let selected = self
            .command_suggestion_selected
            .min(current_suggestions.len().saturating_sub(1));
        let (cmd, _) = &current_suggestions[selected];
        let base = self.input.clone();
        self.remember_input_undo_state();
        self.input = cmd.clone();
        self.pasted_contents.clear();
        self.clear_input_selection();
        // If unique match, add trailing space for arg-accepting commands
        if current_suggestions.len() == 1 && Self::command_accepts_args(&self.input) {
            self.input.push(' ');
        }
        self.cursor_pos = self.input.len();
        self.tab_completion_state = Some((base, selected));
        self.command_suggestion_selected = 0;
        // Completing to a picker command (`/mode` -> `/model`) opens its
        // preview immediately, exactly as typing the final character or
        // accepting the palette row does; without this the completion
        // landed but the picker waited for the next keystroke.
        self.sync_model_picker_preview_from_input();
        true
    }

    /// Complete an `@`-mention in place.
    ///
    /// `Tab` inserts the highlighted path and advances the highlight so a
    /// second `Tab` cycles to the next match — the same gesture the slash
    /// palette uses, but scoped to the mention token.
    fn autocomplete_mention(&mut self, mention: &super::path_suggest::MentionToken) -> bool {
        let candidates = super::path_suggest::candidates(mention.fragment());
        if candidates.is_empty() {
            return false;
        }
        let selected = self
            .command_suggestion_selected
            .min(candidates.len().saturating_sub(1));
        let label = super::path_suggest::label(&candidates[selected]);
        if !self.replace_mention_with(mention, &label) {
            return false;
        }
        self.command_suggestion_selected = (selected + 1) % candidates.len();
        true
    }

    /// Reset tab completion state (call when user types/modifies input)
    pub fn reset_tab_completion(&mut self) {
        self.tab_completion_state = None;
        self.command_suggestion_selected = 0;
    }

    pub(super) fn command_accepts_args(cmd: &str) -> bool {
        matches!(
            cmd.trim(),
            "/help"
                | "/?"
                | "/btw"
                | "/fork"
                | "/git"
                | "/transcript"
                | "/observe"
                | "/todos"
                | "/splitview"
                | "/split-view"
                | "/model"
                | "/set model"
                | "/agents"
                | "/effort"
                | "/fast"
                | "/transport"
                | "/login"
                | "/auth"
                | "/account"
                | "/account claude"
                | "/account switch"
                | "/account openai"
                | "/account openai-compatible"
                | "/account default-provider"
                | "/account default-model"
                | "/account claude switch"
                | "/account claude remove"
                | "/account openai switch"
                | "/account openai remove"
                | "/usage"
                | "/subscription"
                | "/poke"
                | "/memory"
                | "/test"
                | "/initiatives"
                | "/initiatives show"
                | "/goals"
                | "/goals show"
                | "/swarm"
                | "/plan"
                | "/improve"
                | "/refactor"
                | "/rewind"
                | "/compact"
                | "/compact mode"
                | "/alignment"
                | "/compact-notifications"
                | "/show-alphagrep-output"
                | "/reasoning"
                | "/thinking"
                | "/thinking-display"
                | "/config"
                | "/save"
                | "/rename"
                | "/cache"
        )
    }
}

#[cfg(test)]
#[path = "state_ui_input_helpers/external_cli_suggestion_tests.rs"]
mod external_cli_suggestion_tests;

#[path = "state_ui_input_helpers/suggestion_sources.rs"]
mod suggestion_sources;

#[path = "state_ui_input_helpers/selection_editing.rs"]
mod selection_editing;

#[path = "state_ui_input_helpers/external_history.rs"]
mod external_history;

#[cfg(test)]
pub(crate) use external_history::latest_external_cli_continuation_prompt;

#[cfg(test)]
pub(crate) use external_history::latest_external_cli_continuation_prompt_uncached;

#[cfg(test)]
use external_history::latest_jsonl_suggestion_candidates;

#[cfg(test)]
use external_history::suggestion_candidate_from_jsonl;
