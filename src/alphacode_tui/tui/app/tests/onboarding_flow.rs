// Integration tests for the first-run onboarding flow control logic.

use crate::alphacode_tui::tui::app::onboarding_flow::{ExternalCli, OnboardingFlow, OnboardingPhase};

#[derive(Clone)]
struct QualityFirstOpenAiProvider {
    model: std::sync::Arc<std::sync::RwLock<String>>,
}

#[async_trait::async_trait]
impl Provider for QualityFirstOpenAiProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[crate::message::ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<crate::provider::EventStream> {
        unimplemented!("QualityFirstOpenAiProvider")
    }

    fn name(&self) -> &str {
        "OpenAI"
    }

    fn model(&self) -> String {
        self.model.read().unwrap().clone()
    }

    fn model_routes(&self) -> Vec<crate::provider::ModelRoute> {
        vec![
            crate::provider::ModelRoute {
                model: crate::alphacode_provider_core::DEFAULT_CLAUDE_MODEL.to_string(),
                provider: "Anthropic".to_string(),
                api_method: "claude-oauth".to_string(),
                available: true,
                detail: String::new(),
                cheapness: None,
            },
            crate::provider::ModelRoute {
                model: "gpt-5.1".to_string(),
                provider: "OpenAI".to_string(),
                api_method: "openai-api-key".to_string(),
                available: true,
                detail: String::new(),
                cheapness: None,
            },
            crate::provider::ModelRoute {
                model: crate::alphacode_provider_core::DEFAULT_OPENAI_MODEL.to_string(),
                provider: "OpenAI".to_string(),
                api_method: "openai-api-key".to_string(),
                available: true,
                detail: String::new(),
                cheapness: None,
            },
        ]
    }

    fn set_model(&self, model: &str) -> Result<()> {
        let bare = model.rsplit_once(':').map_or(model, |(_, bare)| bare);
        *self.model.write().unwrap() = bare.to_string();
        Ok(())
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

fn quality_first_openai_test_app() -> App {
    let provider: Arc<dyn Provider> = Arc::new(QualityFirstOpenAiProvider {
        model: std::sync::Arc::new(std::sync::RwLock::new("gpt-5.1".to_string())),
    });
    let runtime = tokio::runtime::Runtime::new().expect("registry runtime");
    let registry = runtime.block_on(crate::tool::Registry::new(provider.clone()));
    App::new_for_test_harness(provider, registry)
}

fn onboarding_test_app() -> App {
    let mut app = create_test_app();
    // Force the flow on regardless of the on-disk new-user heuristic.
    app.onboarding_flow = Some(OnboardingFlow::begin());
    app
}

/// Restores `ALPHACODE_INITIAL_PROVIDER_EXPLICIT` when the test ends.
///
/// Constructing an `App` stamps it (provider activation sets it to `"1"`), so a
/// test that clears it to exercise a first-run path would otherwise leak that
/// into every test that runs after it — and the tests run in parallel.
struct ExplicitEnvVarRestore(Option<std::ffi::OsString>);

impl ExplicitEnvVarRestore {
    fn new(previous: Option<std::ffi::OsString>) -> Self {
        Self(previous)
    }
}

impl Drop for ExplicitEnvVarRestore {
    fn drop(&mut self) {
        match self.0.take() {
            Some(value) => crate::alphacode_core::env::set_var(
                "ALPHACODE_INITIAL_PROVIDER_EXPLICIT",
                value,
            ),
            None => crate::alphacode_core::env::remove_var("ALPHACODE_INITIAL_PROVIDER_EXPLICIT"),
        }
    }
}

// ---------------------------------------------------------------------------
// Liveness: a first-run user can never be permanently stranded.
//
// The dangerous failure mode is a phase whose only exit depends on an external
// async event (a `LoginCompleted` bus message) that might never arrive. These
// tests prove that from every reachable phase there is *always* a forward path
// using only inputs the user is guaranteed to have: a key press, or the passage
// of time via the tick watchdog. No test here depends on an async event firing.
// ---------------------------------------------------------------------------

/// A phase is a "safe resting/exit state" if the user is no longer trapped by
/// the guided flow: onboarding finished (`None`/`Done`), they reached a ready
/// surface (`Suggestions`/`StartChoice`), or an interactive picker overlay is
/// open for them to act in.
fn onboarding_state_is_escapable(app: &App) -> bool {
    use crate::alphacode_tui::tui::app::onboarding_flow::OnboardingPhase;
    if app.inline_interactive_state.is_some() || app.session_picker_overlay.is_some() {
        return true;
    }
    match app.onboarding_phase() {
        None => true, // flow finished / inactive
        Some(OnboardingPhase::Suggestions) => true,
        Some(OnboardingPhase::StartChoice { .. }) => true,
        Some(OnboardingPhase::Done) => true,
        _ => false,
    }
}

/// Point the session at a real Git checkout so the recent-project review
/// resolves a repository deterministically regardless of where the test binary
/// runs (the suite must not depend on the ambient cwd being inside a repo).
fn with_git_repo_working_dir(app: &mut App) -> tempfile::TempDir {
    let repo = create_alphacode_repo_fixture();
    app.session.working_dir = Some(repo.path().to_string_lossy().into_owned());
    repo
}

#[path = "onboarding_flow/onboarding_and_auth.rs"]
mod onboarding_flow_onboarding_and_auth;

#[path = "onboarding_flow/input_and_commands.rs"]
mod onboarding_flow_input_and_commands;

#[path = "onboarding_flow/model_selection.rs"]
mod onboarding_flow_model_selection;

#[path = "onboarding_flow/session_lifecycle.rs"]
mod onboarding_flow_session_lifecycle;
