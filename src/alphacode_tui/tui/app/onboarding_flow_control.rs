//! Control logic / phase transitions for the first-run onboarding flow.
//!
//! See [`super::onboarding_flow`] for the phase definitions. This module hangs
//! the driving methods off `App` so the rest of the TUI can advance the flow in
//! response to login, model selection, key presses, and the auto-advance timer.

use super::onboarding_flow::{
    ExternalCli, ImportReview, OnboardingFlow, OnboardingPendingValidation, OnboardingPhase,
    SummaryPill, TelemetryLevel,
};
use super::{App, DisplayMessage, SessionPickerMode};
use crate::alphacode_tui::import::repo_ranking::{self, SessionLocation};
use crate::alphacode_tui::tui::session_picker::{SessionPicker, load_sessions};
use crossterm::event::KeyCode;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

impl App {
    /// How long the onboarding flow waits on an in-flight login import before
    /// the tick watchdog assumes the async `LoginCompleted` event is never
    /// coming and recovers into the failure screen. Generous enough that a slow
    /// (network) credential validation completes normally, short enough that a
    /// genuinely wedged import can't trap a first-run user.
    const ONBOARDING_IMPORT_WATCHDOG: Duration = Duration::from_secs(20);

    /// Whether the guided onboarding flow is currently driving the UI.
    pub(super) fn onboarding_flow_active(&self) -> bool {
        self.onboarding_flow
            .as_ref()
            .map(OnboardingFlow::is_active)
            .unwrap_or(false)
    }

    /// The current onboarding phase, if the flow is active.
    pub(super) fn onboarding_phase(&self) -> Option<&OnboardingPhase> {
        self.onboarding_flow
            .as_ref()
            .filter(|flow| flow.is_active())
            .map(|flow| &flow.phase)
    }

    /// Gate + start the flow after a successful login. Only fires for brand-new
    /// users (no prior onboarding flow this session) so returning users who
    /// re-auth aren't dragged through onboarding.
    pub(super) fn maybe_begin_onboarding_flow_after_login(&mut self) {
        // If the flow is already running, a successful login means we should
        // leave the in-TUI `Login` phase and continue into model selection.
        if self.onboarding_flow.is_some() {
            self.onboarding_after_login();
        }
        // DISABLED: first-run onboarding is intentionally suppressed. A fresh
        // install that successfully logs in (via `/login` or any other path)
        // should land directly on the normal new-session screen instead of
        // being walked through the post-login "Ready to use / Needs attention"
        // readiness block. Returning here keeps an existing flow advancing
        // (e.g. simulator-driven) but never auto-starts the flow from scratch.
    }

    /// One-shot startup check: the fresh-install path logs the user in at the CLI
    /// *before* the TUI launches, so no in-TUI login event ever fires. If we boot
    /// already authenticated as a brand-new user, kick the guided flow here.
    ///
    /// Returns without committing the one-shot guard until auth is actually
    /// resolved (the server may still be bootstrapping on the first ticks), so a
    /// momentary "not yet authenticated" reading doesn't permanently skip the
    /// flow. Once we either start the flow or conclude it shouldn't run, the
    /// guard is set and this becomes a no-op for the rest of the session.
    ///
    /// DISABLED: first-run onboarding is intentionally suppressed. The guided
    /// "How would you like to begin?" prompt and the post-login "Ready to use /
    /// Needs attention" readiness block are no longer shown; the TUI simply
    /// opens a normal new-session screen. Users can still trigger login and
    /// model validation manually via `/login` and `/model`. We still commit
    /// `onboarding_startup_checked` so subsequent ticks stay a no-op.
    pub(super) fn maybe_begin_onboarding_flow_on_startup(&mut self) {
        if self.onboarding_startup_checked {
            return;
        }
        self.onboarding_startup_checked = true;
    }

    /// Begin the guided post-login flow. Called once auth becomes available on a
    /// fresh install (login/import completes). New users are not forced through a
    /// model picker; the default route is used and `/model` remains available.
    ///
    /// No-op if a flow is already running or the user is experienced.
    #[cfg_attr(not(test), allow(dead_code))] // exercised by `mod tests` in onboarding_flow.rs
    pub(super) fn begin_onboarding_flow(&mut self) {
        if self.onboarding_flow.is_some() {
            return;
        }
        self.onboarding_flow = Some(OnboardingFlow::begin());
        self.onboarding_after_model_select();
    }

    /// Begin the guided flow at the in-TUI `Login` phase. Used on a fresh
    /// install that booted without working credentials (the CLI no longer logs
    /// in before the TUI launches).
    ///
    /// If we detect importable external logins (Codex/Claude/Cursor/etc.), we
    /// arm a per-candidate yes/no walkthrough so the user can step through each
    /// detected login and choose whether to import it. Otherwise we ask a simple
    /// "Log in to OpenAI?" Yes/No.
    ///
    /// No-op if a flow is already running.
    #[cfg_attr(not(test), allow(dead_code))] // exercised by `mod tests` in onboarding_flow.rs
    pub(super) fn begin_onboarding_flow_at_login(&mut self) {
        if self.onboarding_flow.is_some() {
            return;
        }
        // Detect importable external logins and, if any, build a per-candidate
        // yes/no walkthrough rendered by the onboarding welcome screen.
        let import = match crate::external_auth::pending_external_auth_review_candidates() {
            Ok(candidates) => ImportReview::new(candidates),
            Err(err) => {
                crate::logging::error(&format!(
                    "onboarding: failed to inspect external login sources: {err}"
                ));
                None
            }
        };
        let had_imports = import.is_some();
        self.onboarding_flow = Some(OnboardingFlow::begin_at_login(import));
        // The login prompt is rendered by the onboarding welcome screen
        // (`onboarding_welcome_kind`) so it survives in remote mode.
        if had_imports {
            self.set_status_notice(
                "Welcome to alphacode: review detected logins (arrows/hl to move, Enter to choose)",
            );
        } else {
            self.set_status_notice(
                "Log in to OpenAI? Yes/No - hl to move, Enter to choose (No skips for now)",
            );
        }
    }

    /// Start the default first-run login when no external logins were detected.
    /// We point brand-new users straight at OpenAI (ChatGPT) rather than the full
    /// provider picker, since that is the most common first login. The provider
    /// picker is still reachable via `/login`.
    pub(super) fn onboarding_start_default_login(&mut self) {
        crate::telemetry::record_setup_step_once("login_picker_opened");
        self.start_login_provider(crate::provider_catalog::OPENAI_LOGIN_PROVIDER);
        self.set_status_notice("Login: opening OpenAI sign-in (or type /login for others)");
    }

    /// Advance out of a login phase once credentials are available. Prompt and
    /// transcript content sharing stays off unless the user explicitly opted in
    /// on the "Telemetry settings" page, so we only write the default when no
    /// choice has been recorded. Advance straight to model selection.
    /// No-op unless the flow is in a login phase.
    pub(super) fn onboarding_after_login(&mut self) {
        if !matches!(
            self.onboarding_phase(),
            Some(OnboardingPhase::Login { .. }) | Some(OnboardingPhase::LoginOpenAi { .. })
        ) {
            return;
        }
        // The import (if any) has resolved; leave the progress state.
        self.onboarding_import_in_progress = None;
        self.onboarding_import_error = None;
        // Content sharing is opt-in and off by default. Respect an explicit
        // choice from the telemetry settings page instead of overwriting it.
        if !self.onboarding_telemetry_choice_made {
            crate::telemetry::set_content_sharing_enabled(false);
        }
        if let Some(flow) = self.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::ModelSelect;
        }
        self.onboarding_after_model_select();
    }

    /// Advance out of model selection into the simple first-run choice: run the
    /// suggested Git-based bug review or start with a blank new session.
    pub(super) fn onboarding_after_model_select(&mut self) {
        if !matches!(self.onboarding_phase(), Some(OnboardingPhase::ModelSelect)) {
            return;
        }
        self.onboarding_open_start_choice();
    }

    /// Enter the "Continue where you left off?" phase. Highlightable Yes/No
    /// with a [`DECISION_TIMEOUT`] countdown; the default (and timeout choice)
    /// is "Yes" so the resume menu opens unless the user declines.
    ///
    /// Retained for compatibility with replay/test fixtures and the
    /// `ContinuePrompt` rendering/key/tick paths. The live onboarding flow now
    /// opens the two-action start choice directly.
    #[allow(dead_code)]
    fn onboarding_enter_continue_prompt(&mut self, cli: ExternalCli) {
        if let Some(flow) = self.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::ContinuePrompt {
                cli,
                yes_highlighted: true,
                shown_at: Instant::now(),
            };
        }
        // The continue prompt is rendered by the onboarding welcome screen
        // (`onboarding_welcome_kind`) so it survives in remote mode.
        self.update_onboarding_continue_prompt_status(cli);
    }

    /// Refresh the status notice with the continue-prompt countdown.
    fn update_onboarding_continue_prompt_status(&mut self, cli: ExternalCli) {
        let remaining = self
            .onboarding_flow
            .as_ref()
            .and_then(OnboardingFlow::decision_seconds_remaining)
            .unwrap_or(0);
        self.set_status_notice(format!(
            "Continue a session where you left off in {}? Opens the resume menu in {remaining}s (Yes/No)",
            cli.label()
        ));
    }

    /// Answer the continue prompt. `true` -> open the transcript picker;
    /// `false` -> fall through to the suggestion cards.
    pub(super) fn onboarding_answer_continue(&mut self, wants_continue: bool) {
        let cli = match self.onboarding_phase() {
            Some(OnboardingPhase::ContinuePrompt { cli, .. }) => *cli,
            _ => return,
        };
        if wants_continue {
            let _ = cli;
            self.onboarding_open_start_choice();
        } else {
            self.onboarding_show_suggestions();
        }
    }

    /// Intercept keys for the guided onboarding welcome phases:
    /// - `ModelSelect`: we tell the user to run /model; Enter is also a
    ///   shortcut that opens the model picker from the welcome screen.
    /// - `ContinuePrompt`: Y/Enter continues, N/Esc declines.
    /// - `LoginOpenAi`: Left/h -> Yes, Right/l -> No, toggle with
    ///   Up/Down/k/j/Tab; y/n commit directly, Enter/Space commit the
    ///   highlighted default (Yes -> OpenAI sign-in, No -> finish onboarding).
    ///
    /// Returns true if the key was consumed.
    pub(super) fn handle_onboarding_continue_prompt_key(&mut self, code: KeyCode) -> bool {
        // While a provider login is awaiting typed input (an API key, env var
        // value, endpoint, etc.) the onboarding flow is still parked in a
        // `Login`/`LoginOpenAi` phase, but the user is now typing into the
        // pending-login prompt rather than driving the welcome-screen Yes/No.
        // If we kept intercepting keys here, Enter would re-open the provider
        // picker (the reported "pick provider -> enter key -> asks again" loop)
        // and characters like h/l/j/k/y/n would be eaten as navigation. Let the
        // normal input path handle everything until the pending entry resolves.
        if self.pending_login.is_some() || self.pending_account_input.is_some() {
            return false;
        }
        // Universal escape hatch. From any guided pre-ready phase, Esc always
        // leaves onboarding to the normal new-session screen. This is the last
        // line of the liveness guarantee: no matter what state the flow is in
        // (including async-wait states), one key the user always has gets them
        // out. We only handle it on the welcome card itself; when an inline
        // overlay (picker / sign-in) is open we let Esc close that first.
        if code == KeyCode::Esc
            && self.inline_interactive_state.is_none()
            // The telemetry settings sub-page owns Esc (review-28: it means
            // "telemetry OFF" there), so the global bail-out does not apply there.
            && !self.onboarding_telemetry_page_open()
            && self.session_picker_overlay.is_none()
            && self.login_picker_overlay.is_none()
            && self.account_picker_overlay.is_none()
            && matches!(
                self.onboarding_phase(),
                Some(
                    OnboardingPhase::Login { .. }
                        | OnboardingPhase::LoginOpenAi { .. }
                        | OnboardingPhase::ModelSelect
                        | OnboardingPhase::ContinuePrompt { .. }
                )
            )
        {
            self.onboarding_import_in_progress = None;
            self.onboarding_import_error = None;
            self.onboarding_finish();
            let login = Self::onboarding_login_suggestion();
            self.set_status_notice(format!(
                "Onboarding skipped - run {login} when you're ready"
            ));
            return true;
        }
        match self.onboarding_phase() {
            Some(OnboardingPhase::Login { import }) => {
                // No detected imports remaining: this is the recovery fallback
                // (an import failed or the user declined every detected login).
                // Point them at the provider picker. Only intercept Enter from
                // the welcome screen; if an overlay is already open let it commit.
                if import.is_none() {
                    return match code {
                        KeyCode::Enter if self.inline_interactive_state.is_none() => {
                            // Clear the failure notice now that the user is acting
                            // on it, so a later retry starts from a clean screen.
                            self.onboarding_import_error = None;
                            self.show_interactive_login();
                            true
                        }
                        // On the failure screen, H hands the fix to a coding
                        // agent the user recently used (prepares a repair brief).
                        KeyCode::Char('h') | KeyCode::Char('H')
                            if self.onboarding_import_error.is_some() =>
                        {
                            self.onboarding_prepare_agent_repair_brief();
                            true
                        }
                        _ => false,
                    };
                }
                // A per-candidate import walkthrough is active. Drive it with the
                // arrow / vim keys; Enter or Space commits the highlighted Yes/No
                // and advances. Don't intercept once an inline overlay is open.
                if self.inline_interactive_state.is_some() {
                    return false;
                }
                self.handle_onboarding_import_review_key(code)
            }
            Some(OnboardingPhase::LoginOpenAi { .. }) => {
                // Don't intercept once an inline overlay (the OpenAI sign-in or
                // the provider picker) is already open.
                if self.inline_interactive_state.is_some() {
                    return false;
                }
                self.handle_onboarding_login_openai_key(code)
            }
            Some(OnboardingPhase::ModelSelect) => match code {
                // Enter opens the model picker, but only from the welcome
                // screen. If a picker (or any inline overlay) is already open,
                // let it handle Enter so the selection can commit.
                KeyCode::Enter if self.inline_interactive_state.is_none() => {
                    self.open_model_picker();
                    true
                }
                _ => false,
            },
            Some(OnboardingPhase::ContinuePrompt { .. }) => {
                self.handle_onboarding_continue_choice_key(code)
            }
            _ => false,
        }
    }

    /// Handle a key while the "continue where you left off?" prompt is up.
    /// Yes/No sit side by side (default highlight is "Yes"), matching the
    /// import and telemetry-consent prompts:
    ///   - Left / h  -> highlight "Yes"
    ///   - Right / l -> highlight "No"
    ///   - Up / Down / k / j / Tab -> toggle
    ///   - y / Y -> continue;  n / N / Esc -> decline (both commit)
    ///   - Enter / Space -> commit the highlighted choice
    fn handle_onboarding_continue_choice_key(&mut self, code: KeyCode) -> bool {
        let cli = match self.onboarding_phase() {
            Some(OnboardingPhase::ContinuePrompt { cli, .. }) => *cli,
            _ => return false,
        };
        let Some(flow) = self.onboarding_flow.as_mut() else {
            return false;
        };
        let OnboardingPhase::ContinuePrompt {
            yes_highlighted, ..
        } = &mut flow.phase
        else {
            return false;
        };
        match code {
            KeyCode::Left | KeyCode::Char('h') => {
                *yes_highlighted = true;
                self.update_onboarding_continue_prompt_status(cli);
                true
            }
            KeyCode::Right | KeyCode::Char('l') => {
                *yes_highlighted = false;
                self.update_onboarding_continue_prompt_status(cli);
                true
            }
            KeyCode::Up
            | KeyCode::Down
            | KeyCode::Char('k')
            | KeyCode::Char('j')
            | KeyCode::Tab => {
                *yes_highlighted = !*yes_highlighted;
                self.update_onboarding_continue_prompt_status(cli);
                true
            }
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                self.onboarding_answer_continue(true);
                true
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                self.onboarding_answer_continue(false);
                true
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                let wants_continue = *yes_highlighted;
                self.onboarding_answer_continue(wants_continue);
                true
            }
            _ => false,
        }
    }

    /// Handle a key while the single-screen import list is active.
    /// Returns true if the key was consumed.
    ///
    /// The screen has two modes:
    ///   * Summary (default): a read-only list of everything we detected, with
    ///     two pills below it. "Continue" (preselected) imports everything;
    ///     "Choose what to import" switches to the checkbox list. Arrows/Tab
    ///     move between the pills, Enter/Space commit the focused pill.
    ///   * Choose (checkbox list): per-login Yes/No rows.
    ///     - Up / Down / k / j -> move the cursor between logins
    ///     - Left / h / y -> choose "Yes" (import) for the highlighted login
    ///     - Right / l / n -> choose "No" (skip) for the highlighted login
    ///     - Space -> toggle the highlighted login between Yes and No
    ///     - Enter -> import every "Yes" login and finish
    fn handle_onboarding_import_review_key(&mut self, code: KeyCode) -> bool {
        // `finished` means the user committed the import (so we kick it off
        // outside the borrow).
        let mut finished = false;
        // Set when the user committed a telemetry level, so we persist it
        // outside the review borrow.
        let mut telemetry_choice = None;
        {
            let Some(review) = self.onboarding_import_review_mut() else {
                return false;
            };
            if let Some(level) = review.telemetry {
                // Telemetry settings sub-page: three stacked options, most
                // sharing first. Up/Down move, Enter commits and returns.
                // Review-28: Esc means OFF here — escaping a consent prompt
                // must never be read as consent, and "go back unchanged"
                // silently kept the default-on state. Esc now commits the
                // `Nothing` level (persisted below like any other choice).
                // Left/h still just goes back without changing anything.
                match code {
                    KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
                        review.telemetry_step(false)
                    }
                    KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                        review.telemetry_step(true)
                    }
                    KeyCode::Esc => {
                        telemetry_choice = Some(TelemetryLevel::Nothing);
                        review.close_telemetry();
                    }
                    KeyCode::Left | KeyCode::Char('h') => review.close_telemetry(),
                    KeyCode::Enter | KeyCode::Char(' ') => {
                        telemetry_choice = Some(level);
                        review.close_telemetry();
                    }
                    _ => return false,
                }
            } else if !review.choosing {
                // Summary mode: three pills, "Continue" (preselected),
                // "Import less", and "Telemetry settings". Left/Right (and
                // Tab) move between them; Enter/Space commit the focused one.
                match code {
                    KeyCode::Left
                    | KeyCode::Up
                    | KeyCode::BackTab
                    | KeyCode::Char('h')
                    | KeyCode::Char('k') => review.summary_step(false),
                    KeyCode::Right
                    | KeyCode::Down
                    | KeyCode::Tab
                    | KeyCode::Char('j')
                    | KeyCode::Char('l') => review.summary_step(true),
                    // c is a direct shortcut into choose mode.
                    KeyCode::Char('c') | KeyCode::Char('C') => review.enter_choose_mode(),
                    // t jumps straight to the telemetry settings page.
                    KeyCode::Char('t') | KeyCode::Char('T') => review.open_telemetry(),
                    // y = "yes, import everything" regardless of pill focus, so
                    // the timeout is never a forced wait.
                    KeyCode::Char('y') | KeyCode::Char('Y') => finished = true,
                    KeyCode::Enter | KeyCode::Char(' ') => match review.summary_pill {
                        SummaryPill::Continue => finished = true,
                        SummaryPill::ImportLess => review.enter_choose_mode(),
                        SummaryPill::Telemetry => review.open_telemetry(),
                    },
                    _ => return false,
                }
            } else {
                match code {
                    KeyCode::Up | KeyCode::Char('k') => review.cursor_up(),
                    KeyCode::Down | KeyCode::Char('j') => review.cursor_down(),
                    // Left = Yes (import), Right = No (skip), for the highlighted row.
                    KeyCode::Left
                    | KeyCode::Char('h')
                    | KeyCode::Char('y')
                    | KeyCode::Char('Y') => review.set_current(true),
                    KeyCode::Right
                    | KeyCode::Char('l')
                    | KeyCode::Char('n')
                    | KeyCode::Char('N') => review.set_current(false),
                    // Space toggles the highlighted row between Yes and No.
                    KeyCode::Char(' ') => review.toggle_current(),
                    // Enter commits the whole list (import all chosen logins).
                    KeyCode::Enter => finished = true,
                    _ => return false,
                }
            }
        }
        if let Some(level) = telemetry_choice {
            level.persist();
            self.onboarding_telemetry_choice_made = true;
            self.set_status_notice(level.status_label().to_string());
            return true;
        }
        if finished {
            self.onboarding_finish_import_review();
        } else {
            self.update_onboarding_import_review_status();
        }
        true
    }

    /// Handle a key while the "Log in to OpenAI?" prompt is up. Yes/No sit side
    /// by side (default highlight is "Yes"):
    ///   - Left / h  -> highlight "Yes"
    ///   - Right / l -> highlight "No"
    ///   - Up / Down / k / j / Tab -> toggle
    ///   - y / Y -> log in to OpenAI;  n / N -> skip and finish onboarding
    ///   - Enter / Space -> commit the highlighted choice
    fn handle_onboarding_login_openai_key(&mut self, code: KeyCode) -> bool {
        let Some(flow) = self.onboarding_flow.as_mut() else {
            return false;
        };
        let OnboardingPhase::LoginOpenAi { yes_highlighted } = &mut flow.phase else {
            return false;
        };
        match code {
            KeyCode::Left | KeyCode::Char('h') => {
                *yes_highlighted = true;
                self.update_onboarding_login_openai_status();
                true
            }
            KeyCode::Right | KeyCode::Char('l') => {
                *yes_highlighted = false;
                self.update_onboarding_login_openai_status();
                true
            }
            KeyCode::Up
            | KeyCode::Down
            | KeyCode::Char('k')
            | KeyCode::Char('j')
            | KeyCode::Tab => {
                *yes_highlighted = !*yes_highlighted;
                self.update_onboarding_login_openai_status();
                true
            }
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                self.onboarding_answer_login_openai(true);
                true
            }
            KeyCode::Char('n') | KeyCode::Char('N') => {
                self.onboarding_answer_login_openai(false);
                true
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                let wants_openai = *yes_highlighted;
                self.onboarding_answer_login_openai(wants_openai);
                true
            }
            _ => false,
        }
    }

    /// Answer the "Log in to OpenAI?" prompt. Yes starts the OpenAI sign-in;
    /// No exits onboarding and drops the user on the normal new-session screen
    /// with a system message telling them to run `/login` when they're ready.
    ///
    /// We intentionally do NOT open the inline provider picker on "No": that
    /// flow has a flaky input widget (typed characters were not echoed), and
    /// finishing onboarding straight to the usual screen is simpler and more
    /// robust. The user can pick any provider via `/login` at their own pace.
    pub(super) fn onboarding_answer_login_openai(&mut self, wants_openai: bool) {
        if !matches!(
            self.onboarding_phase(),
            Some(OnboardingPhase::LoginOpenAi { .. })
        ) {
            return;
        }
        if wants_openai {
            self.onboarding_start_default_login();
        } else {
            self.onboarding_finish();
            let login = Self::onboarding_login_suggestion();
            let hint = if login == "/login" {
                "No problem. When you're ready to log in, run /login to pick a provider \
                 (OpenAI, Anthropic, Gemini, OpenRouter, and more)."
                    .to_string()
            } else {
                format!(
                    "No problem. When you're ready, run {login} to reuse the credentials \
                     already on this machine, or /login to pick another provider."
                )
            };
            self.push_display_message(DisplayMessage::system(hint));
            self.set_status_notice(format!("Run {login} when you're ready"));
        }
    }

    /// Refresh the status notice for the "Log in to OpenAI?" prompt.
    fn update_onboarding_login_openai_status(&mut self) {
        let yes = matches!(
            self.onboarding_phase(),
            Some(OnboardingPhase::LoginOpenAi {
                yes_highlighted: true
            })
        );
        let choice = if yes { "Yes" } else { "No" };
        self.set_status_notice(format!(
            "Log in to OpenAI? [{choice}] - hl to move, Enter to choose (No skips for now)"
        ));
    }

    /// Mutable access to the active import walkthrough, if any.
    fn onboarding_import_review_mut(&mut self) -> Option<&mut ImportReview> {
        match self.onboarding_flow.as_mut()?.phase {
            OnboardingPhase::Login {
                import: Some(ref mut review),
            } => Some(review),
            _ => None,
        }
    }

    /// Whether the import screen's telemetry settings sub-page is currently
    /// showing. Used so Esc means "go back" there rather than "leave
    /// onboarding", and so the import countdown pauses while it is open.
    pub(super) fn onboarding_telemetry_page_open(&self) -> bool {
        matches!(
            self.onboarding_phase(),
            Some(OnboardingPhase::Login {
                import: Some(review)
            }) if review.telemetry.is_some()
        )
    }

    /// Refresh the status notice to reflect the current import-list selection.
    fn update_onboarding_import_review_status(&mut self) {
        if let Some(review) = self.onboarding_import_review_mut() {
            let checked = review.checked_count();
            let total = review.total();
            let secs = review.seconds_remaining();
            let notice = if !review.choosing {
                if review.telemetry.is_some() {
                    "Telemetry settings - arrows move, Enter chooses, Esc turns telemetry OFF"
                        .to_string()
                } else {
                    format!(
                        "Found {total} login{} - Enter imports all (review expires in {secs}s), or pick \"Import less\"",
                        if total == 1 { "" } else { "s" },
                    )
                }
            } else {
                format!(
                    "Import {checked} of {total} login{} - Space toggles, arrows move, Enter imports (review expires in {secs}s)",
                    if total == 1 { "" } else { "s" },
                )
            };
            self.set_status_notice(notice);
        }
    }

    /// The walkthrough is complete: run the import for the approved candidates
    /// (if any), then either advance the flow or wait for the import result.
    fn onboarding_finish_import_review(&mut self) {
        // Take the candidates and approved indices out of the phase, then clear
        // the import sub-state so the welcome card stops rendering the prompt.
        let (candidates, approved) = match self.onboarding_import_review_mut() {
            Some(review) => (review.candidates.clone(), review.approved_indices()),
            None => return,
        };
        if let Some(flow) = self.onboarding_flow.as_mut()
            && let OnboardingPhase::Login { ref mut import } = flow.phase
        {
            *import = None;
        }

        if approved.is_empty() {
            // The user declined every detected login. Fall back to manual login
            // so they can still authenticate.
            self.onboarding_import_in_progress = None;
            self.set_status_notice("No logins imported. Press Enter to choose a provider.");
            return;
        }

        // Mark the import as in-flight so the welcome card shows an "Importing
        // your logins..." progress state (not the manual-login recovery copy)
        // until the async LoginCompleted event advances or fails the flow.
        self.onboarding_import_in_progress = Some(Instant::now());
        // Remember the first approved login's provider so a later failure can
        // target the agent repair brief at the right `alphacode auth-test --provider`.
        self.onboarding_import_failed_provider = approved
            .first()
            .and_then(|&i| candidates.get(i))
            .and_then(|c| {
                c.telemetry_auth_labels()
                    .first()
                    .map(|(p, _)| p.to_string())
            });
        // Kick off the import on the runtime; the LoginCompleted event advances
        // onboarding and activates the provider.
        self.set_status_notice("Login: importing selected logins...");
        // Grab the runtime handle explicitly: this path is reachable straight
        // from a key handler (Enter/y on the summary screen), and a bare
        // `tokio::spawn` would panic if no runtime is running (tests, exotic
        // embeddings). Failing the import gracefully keeps the liveness
        // guarantee: the user lands on the recovery screen, not a crash.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            self.onboarding_handle_login_failed(Some(
                "The import could not start (no async runtime).".to_string(),
            ));
            return;
        };
        runtime.spawn(async move {
            let outcome = match crate::external_auth::run_external_auth_auto_import_candidates(
                &candidates,
                &approved,
            )
            .await
            {
                Ok(outcome) => outcome,
                Err(err) => {
                    crate::bus::Bus::global().publish(crate::bus::BusEvent::LoginCompleted(
                        crate::bus::LoginCompleted {
                            provider: "auto-import".to_string(),
                            success: false,
                            message: format!("Auto import failed: {}", err),
                        },
                    ));
                    return;
                }
            };
            // Auto-import bypasses the manual `pending_login` path, so record
            // `auth_success` here for each imported provider. Without this the
            // onboarding activation funnel undercounts every imported login
            // (the happy path of the guided first-run flow).
            for (provider, method) in &outcome.imported_auth_labels {
                crate::telemetry::record_auth_success(provider, method);
            }
            // Preserve which runtime should become the first-run default. The old
            // synthetic `auto-import` provider discarded this information, so the
            // auth-refresh path kept the stale pre-import provider and validation
            // immediately failed. Prefer the concrete import outcome first (it
            // knows what was actually imported), then fall back to the global
            // auth status heuristic.
            let imported_provider = outcome
                .preferred_activation_provider()
                .or_else(|| {
                    crate::alphacode_base::auth::lifecycle::preferred_frontier_auth_provider(
                        &crate::alphacode_base::auth::AuthStatus::check_fast(),
                    )
                })
                .unwrap_or("auto-import")
                .to_string();
            crate::bus::Bus::global().publish(crate::bus::BusEvent::LoginCompleted(
                crate::bus::LoginCompleted {
                    provider: imported_provider,
                    success: outcome.imported > 0,
                    message: outcome.render_markdown(),
                },
            ));
        });
    }

    /// Open the action-only onboarding choice. Session history remains available
    /// later through `/resume`, but first run stays focused on two clear paths.
    pub(super) fn onboarding_open_start_choice(&mut self) {
        let mut picker = SessionPicker::new(Vec::new());
        picker.activate_onboarding_banner(Self::onboarding_start_choice_banner_lines());
        self.session_picker_overlay = Some(RefCell::new(picker));
        self.session_picker_mode = SessionPickerMode::Onboarding;
        if let Some(flow) = self.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::StartChoice {
                shown_at: Instant::now(),
            };
        }
        self.onboarding_prefetch_recent_project();
        self.set_status_notice("Choose a suggested review or start a new session (↑↓, Enter)");
    }

    /// Formatted copy shown above the two first-run actions.
    fn onboarding_start_choice_banner_lines() -> Vec<ratatui::text::Line<'static>> {
        use ratatui::style::{Color, Modifier, Style};
        use ratatui::text::{Line, Span};
        let accent = crate::alphacode_tui::tui::color_support::rgb(186, 139, 255);
        vec![
            Line::from(vec![Span::styled(
                "Welcome to alphacode 🎉",
                Style::default().fg(accent).add_modifier(Modifier::BOLD),
            )]),
            Line::from(vec![Span::styled(
                "How would you like to begin?",
                Style::default().fg(Color::White),
            )]),
        ]
    }

    /// Warm the recent-project lookup while the user is still reading the start
    /// choice screen.
    ///
    /// Resolving the newest known Git repository requires a full session-list
    /// scan, which is a cold multi-hundred-millisecond disk walk on machines
    /// with a large `~/.alphacode/sessions` directory. Doing it inline on Enter made
    /// the "Find bugs in what I've been working on" action feel laggy, so run it
    /// off-thread as soon as the choice is displayed and have the key handler
    /// consume the cached answer.
    fn onboarding_prefetch_recent_project(&mut self) {
        if self.is_remote || self.onboarding_recent_project_prefetch.is_some() {
            return;
        }
        let slot: Arc<Mutex<Option<Option<PathBuf>>>> = Arc::new(Mutex::new(None));
        self.onboarding_recent_project_prefetch = Some(slot.clone());
        let session_id = self.session.id.clone();
        // A plain OS thread (not `tokio::spawn`) keeps this blocking filesystem
        // scan off the async runtime and works in tests without a reactor.
        std::thread::spawn(move || {
            let resolved = Self::recent_project_path_from_sessions(&session_id);
            if let Ok(mut slot) = slot.lock() {
                *slot = Some(resolved);
            }
        });
    }

    /// Resolve the project to review before the agent turn starts. The active
    /// session directory wins when it is already inside a Git repository;
    /// otherwise recent native and external session metadata supplies the newest
    /// known repository. This keeps repository discovery out of the model prompt.
    pub(super) fn onboarding_recent_project_path(&self) -> Option<PathBuf> {
        let home = dirs::home_dir();
        let excluded: Vec<PathBuf> = home.iter().cloned().collect();

        if let Some(working_dir) = self.session.working_dir.as_deref() {
            let working_dir = Path::new(working_dir);
            if self.is_remote {
                // The path belongs to the remote runtime and cannot generally be
                // statted by the attached client. Trust the server-provided
                // session directory, but never turn a home-directory launch into
                // a broad home review.
                if !working_dir.as_os_str().is_empty()
                    && home.as_deref().is_none_or(|home| home != working_dir)
                {
                    return Some(working_dir.to_path_buf());
                }
            } else if let Some(root) = repo_ranking::resolve_git_root(working_dir)
                && !excluded.iter().any(|excluded| excluded == &root)
            {
                return Some(root);
            }
        }

        if self.is_remote {
            return None;
        }

        // Prefer the prefetched answer so the action responds immediately.
        if let Some(prefetched) = self
            .onboarding_recent_project_prefetch
            .as_ref()
            .and_then(|slot| slot.lock().ok().and_then(|slot| slot.clone()))
        {
            return prefetched;
        }

        Self::recent_project_path_from_sessions(&self.session.id)
    }

    /// Newest known Git repository across recorded sessions, excluding the
    /// current session and the bare home directory. Blocking: this walks the
    /// session list on disk.
    fn recent_project_path_from_sessions(current_session_id: &str) -> Option<PathBuf> {
        let excluded: Vec<PathBuf> = dirs::home_dir().into_iter().collect();
        let sessions = load_sessions().unwrap_or_default();
        let locations: Vec<SessionLocation> = sessions
            .into_iter()
            .filter(|session| {
                session.id != current_session_id && !session.is_debug && !session.is_canary
            })
            .filter_map(|session| {
                let working_dir = session.working_dir?;
                Some(SessionLocation::new(
                    working_dir,
                    session.last_active_at.or(Some(session.last_message_time)),
                ))
            })
            .collect();
        repo_ranking::most_recent_repository(&locations, &excluded)
    }

    /// First-turn prompt launched by the onboarding recent-project review action.
    /// Repository discovery is deliberately absent: the path has already been
    /// selected programmatically before this prompt is built.
    pub(super) fn onboarding_recent_project_review_prompt(repository: &Path) -> String {
        let repository = format!("{:?}", repository.to_string_lossy());
        format!(
            "Find the most critical architecture problems in the repository at {repository}. Do not fix them yet, and ask me whether I want them fixed once you find them."
        )
    }

    pub(super) fn onboarding_prepare_recent_project_review(&mut self) -> bool {
        let Some(repository) = self.onboarding_recent_project_path() else {
            self.onboarding_show_suggestions();
            self.set_status_notice(
                "No recent Git repository found. Start alphacode inside a project to review it.",
            );
            return false;
        };
        self.onboarding_finish();
        self.input = Self::onboarding_recent_project_review_prompt(&repository);
        self.cursor_pos = self.input.len();
        true
    }

    /// Start the proactive recent-project review on the active runtime.
    ///
    /// Local TUIs consume `pending_turn` in their run loop, while remote-attached
    /// TUIs send queued messages from the remote tick loop. Calling
    /// [`App::submit_input`] in remote mode leaves the client permanently parked
    /// in `Sending` because no local run loop exists to consume that flag.
    pub(super) fn onboarding_start_recent_project_review(&mut self) {
        if !self.onboarding_prepare_recent_project_review() {
            return;
        }
        self.follow_chat_bottom_for_typing();
        if self.is_remote {
            super::input::queue_message(self);
            self.set_status_notice("Architecture review queued");
        } else {
            self.submit_input();
        }
    }

    /// Drop into the optional onboarding suggestion-card state (the "No" /
    /// no-OAuth path). Its auth-aware suggestions stay separate from the
    /// reusable quick-start prompts shown in an ordinary empty chat.
    ///
    /// This is also the "Start a new session" landing screen on first run. We
    /// intentionally keep it clean: the usual login/import system chatter is
    /// suppressed while onboarding drives the UI, and instead of that noise we
    /// kick off a single lightweight live validation of the auto-selected
    /// default model and report it as one tidy "ready"/"failed" line.
    pub(super) fn onboarding_show_suggestions(&mut self) {
        if let Some(flow) = self.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Suggestions;
        }
        let suggestions = self.suggestion_prompts();
        if suggestions.is_empty() {
            self.onboarding_finish();
            self.set_status_notice("You're all set, type anything to start");
            self.onboarding_validate_default_model();
            return;
        }
        let mut body = String::from("Here are a few things you can try:\n");
        for (i, (label, _prompt)) in suggestions.iter().enumerate() {
            body.push_str(&format!("  [{}] {}\n", i + 1, label));
        }
        body.push_str(&format!(
            "Press 1-{} to use one, or just type anything to start.",
            suggestions.len()
        ));
        self.push_display_message(DisplayMessage::system(body));
        self.set_status_notice("Press a number to send a suggestion, or type your own prompt");
        self.onboarding_validate_default_model();
    }

    /// Mark the flow complete; the normal UI takes over.
    pub(super) fn onboarding_finish(&mut self) {
        self.onboarding_auto_model_selection_active
            .store(false, std::sync::atomic::Ordering::Release);
        if let Some(flow) = self.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Done;
        }
    }

    /// A login/import attempt failed while onboarding was driving the Login
    /// phase. Without this, the welcome card stays up (still spinning the donut)
    /// while a red error message renders behind it, which looks broken. Reset
    /// the Login phase to the clean manual-login prompt so the user can pick a
    /// provider and try again; the pushed error message tells them what went
    /// wrong.
    pub(super) fn onboarding_handle_login_failed(&mut self, reason: Option<String>) {
        let in_login_phase = matches!(
            self.onboarding_flow.as_ref().map(|f| &f.phase),
            Some(OnboardingPhase::Login { .. })
        );
        if !in_login_phase {
            return;
        }
        if let Some(flow) = self.onboarding_flow.as_mut()
            && let OnboardingPhase::Login { ref mut import } = flow.phase
        {
            *import = None;
        }
        self.onboarding_import_in_progress = None;
        // Remember a short reason so the recovery screen can explain what went
        // wrong; fall back to a generic line when no detail is available.
        self.onboarding_import_error = Some(
            reason
                .map(|r| Self::summarize_import_error(&r))
                .unwrap_or_else(|| "We couldn't import those logins.".to_string()),
        );
        self.set_status_notice(
            "Import failed. Press Enter to choose a provider and log in manually.",
        );
    }

    /// Condense a (possibly multi-line markdown) import-failure message into a
    /// single short sentence suitable for the recovery screen. Keeps the first
    /// meaningful line and trims markdown/marker noise.
    fn summarize_import_error(raw: &str) -> String {
        let cleaned = raw
            .lines()
            .map(|l| l.trim())
            .find(|l| {
                !l.is_empty() && !l.starts_with("**") && !l.eq_ignore_ascii_case("Logins imported")
            })
            .unwrap_or("We couldn't import those logins.")
            .trim_start_matches(['✕', '✓', '-', ' '])
            .trim();
        let cleaned = if cleaned.is_empty() {
            "We couldn't import those logins."
        } else {
            cleaned
        };
        // Keep it to a single, screen-friendly line, and capitalize the first
        // letter so a lowercase validator message reads as a clean sentence.
        let truncated: String = cleaned.chars().take(120).collect();
        let mut s = String::with_capacity(truncated.len() + 1);
        let mut chars = truncated.chars();
        if let Some(first) = chars.next() {
            s.extend(first.to_uppercase());
            s.push_str(chars.as_str());
        }
        if cleaned.chars().count() > 120 {
            s.push('…');
        }
        s
    }

    /// Prepare the agent-assisted repair brief for the import-failure recovery
    /// screen (triggered by `H`). We detect the coding agent the user used most
    /// recently, build a plain-text brief listing the exact non-interactive
    /// commands the agent can run (`alphacode auth-test --json`, `alphacode login
    /// --api-key-stdin`, `alphacode provider add`), copy it to the clipboard, and
    /// surface it as a system message so the user can paste it into that agent.
    fn onboarding_prepare_agent_repair_brief(&mut self) {
        use crate::alphacode_tui::tui::app::onboarding_repair;
        let Some(failure) = self.onboarding_import_error.clone() else {
            return;
        };
        let agent = onboarding_repair::detect_preferred_repair_agent();
        let provider = self.onboarding_import_failed_provider.as_deref();
        let mut brief = onboarding_repair::build_repair_brief(agent, &failure, provider);
        // Persist the brief to a stable path so a helper agent launched in this
        // directory can read it directly (cat it) instead of relying on a paste.
        if let Some(path) = onboarding_repair::persist_repair_brief(&brief) {
            brief.push_str(&format!("\nThis brief is saved at: {}\n", path.display()));
        }
        let copied = super::helpers::copy_to_clipboard(&brief);
        // Show the brief in the transcript so it is visible even if the
        // clipboard is unavailable (SSH, no display server).
        self.push_display_message(DisplayMessage::system(format!(
            "Agent repair brief (paste into your coding agent):\n\n{brief}"
        )));
        self.set_status_notice(onboarding_repair::repair_brief_status(agent, copied));
    }

    /// Drive auto-advancing phases. Call once per tick/redraw. Returns true if
    /// the flow state changed (so the caller can request a redraw).
    pub(super) fn onboarding_tick(&mut self) -> bool {
        // The onboarding simulator drives phases manually; never auto-advance
        // while it is walking screens.
        if self.onboarding_sim_active() {
            return false;
        }
        // Fresh-install bootstrap: if we were already logged in at the CLI before
        // the TUI launched, no in-TUI login event fired, so evaluate (once)
        // whether to begin the guided flow now that the TUI is up.
        let mut changed = false;
        if !self.onboarding_startup_checked {
            self.maybe_begin_onboarding_flow_on_startup();
            // If startup just kicked the flow on, request a redraw.
            changed = self.onboarding_flow_active();
        }
        // Drive the deferred new-session model validation independently of the
        // flow phase: it may be requested right as the flow finishes (the
        // no-transcripts path calls `onboarding_finish()` before validating), so
        // gating it on `onboarding_flow_active()` would strand it forever.
        if self.onboarding_tick_model_validation() {
            changed = true;
        }
        if !self.onboarding_flow_active() {
            return changed;
        }

        // Watchdog: the login-import runs asynchronously and advances the flow
        // only when its `LoginCompleted` event arrives. If that event never
        // lands (a wedged runtime, a dropped bus event, a sandbox with no
        // runtime), the user would otherwise be stranded forever on the
        // "Importing your logins..." screen. After a hard timeout we recover the
        // flow into the failure-aware recovery screen so the user always has a
        // way forward (Enter -> provider picker).
        if let Some(started_at) = self.onboarding_import_in_progress {
            if started_at.elapsed() >= Self::ONBOARDING_IMPORT_WATCHDOG
                && matches!(
                    self.onboarding_phase(),
                    Some(OnboardingPhase::Login { import: None })
                )
            {
                self.onboarding_handle_login_failed(Some(
                    "The import is taking longer than expected.".to_string(),
                ));
                return true;
            }
            // Keep redrawing so the progress screen animates while we wait.
            changed = true;
        }

        // A login import requires explicit approval. A timed-out review
        // returns to manual sign-in. The continue prompt has its own default.
        let decision_timed_out = self
            .onboarding_flow
            .as_ref()
            .map(OnboardingFlow::decision_timed_out)
            .unwrap_or(false);
        match self.onboarding_phase().cloned() {
            Some(OnboardingPhase::Login {
                import: Some(_), ..
            }) => {
                if decision_timed_out {
                    if let Some(flow) = self.onboarding_flow.as_mut() {
                        flow.phase = OnboardingPhase::Login { import: None };
                    }
                    self.set_status_notice(
                        "Login review expired. Press Enter to choose a provider.",
                    );
                    return true;
                }
                // Keep the countdown notice fresh.
                self.update_onboarding_import_review_status();
                return true;
            }
            Some(OnboardingPhase::ContinuePrompt {
                yes_highlighted,
                cli,
                ..
            }) => {
                if decision_timed_out {
                    // Timeout default is the highlighted option (Yes by default).
                    self.onboarding_answer_continue(yes_highlighted);
                    return true;
                }
                self.update_onboarding_continue_prompt_status(cli);
                return true;
            }
            _ => {}
        }

        // The action picker waits for an explicit choice. Return `changed` so the
        // import-progress watchdog keeps the screen repainting while it waits.
        changed
    }
}

#[path = "onboarding_flow_control/model_validation.rs"]
mod model_validation;
