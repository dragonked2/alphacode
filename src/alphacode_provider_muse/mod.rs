//! Muse.ai remote-agent provider.
//!
//! Muse is a *stateful remote agent*: it owns the conversation, memory and tools
//! on the user's VM. Alphacode sends the system prompt and tool contract once,
//! when it opens the dedicated Muse side chat, and thereafter forwards only the
//! new content of each turn.
//!
//! Consequences that are reported honestly rather than faked:
//!
//! * **No native tool calling.** Muse has no tool-call wire format, so Alphacode
//!   asks for an explicitly marked JSON block, validates the tool against its own
//!   registry, and executes it locally.
//! * **System prompt is sent once.** The side chat keeps it; repeating it every
//!   turn would duplicate the persona and overflow the gateway frame limit.
//! * **No token streaming.** The gateway has no incremental reply API, so the
//!   whole reply is delivered once it completes. The UI shows a waiting state.
//! * **No model list.** There is exactly one agent; no invented model ids.

mod prompt;

pub use prompt::{TOOL_MARKER_CLOSE, TOOL_MARKER_OPEN};

use crate::alphacode_message_types::{Message, StreamEvent, ToolDefinition};
use crate::alphacode_muse::{MAX_REPLY_WAIT, gateway::MuseGateway};
use crate::alphacode_provider_core::{EventStream, ModelRoute, Provider};
use anyhow::Result;
use async_trait::async_trait;
use prompt::{build_followup_prompt, build_prompt, parse_tool_request};
use std::sync::{Arc, Mutex};
use tokio::sync::Mutex as AsyncMutex;

/// The one user-facing model name Muse exposes.
///
/// Muse is a single stateful agent, so there is exactly one selectable model.
/// It is named for what it is rather than inventing a model id the API does not
/// publish.
pub const MODEL_ID: &str = "Muse Assistant";

/// Stable, machine-facing transport key used inside model specs (`muse:`).
pub const TRANSPORT_KEY: &str = "muse";

/// Muse.ai provider bound to one Alphacode conversation.
pub struct MuseProvider {
    /// Remote Muse side-chat id for this Alphacode conversation. Created lazily
    /// so a provider that is never used costs nothing.
    session_id: Arc<AsyncMutex<Option<String>>>,
    /// Optional title used when the remote side chat is created.
    title: Mutex<Option<String>>,
}

impl MuseProvider {
    pub fn new() -> Self {
        Self {
            session_id: Arc::new(AsyncMutex::new(None)),
            title: Mutex::new(None),
        }
    }

    /// The remote Muse side-chat id, once one has been created.
    pub fn remote_session_id(&self) -> Option<String> {
        self.session_id.try_lock().ok()?.clone()
    }

    /// Name the remote side chat that will be created on first use.
    pub fn with_title(self, title: impl Into<String>) -> Self {
        *self.title.lock().unwrap_or_else(|p| p.into_inner()) = Some(title.into());
        self
    }
}

impl Default for MuseProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Provider for MuseProvider {
    async fn complete(
        &self,
        messages: &[Message],
        tools: &[ToolDefinition],
        system: &str,
        resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        let session = crate::alphacode_muse::auth::load().ok_or_else(|| {
            anyhow::anyhow!(
                "Muse.ai is not connected. Run /login and choose Muse.ai to connect your account."
            )
        })?;

        let mut gateway = MuseGateway::connect(&session.cookie).await?;

        let mut saved_id = Arc::clone(&self.session_id).lock_owned().await;
        // The system prompt and tool contract belong to the first turn of a
        // remote side chat. Once it exists, Muse already holds them, so a
        // follow-up carries only the new turn instead of the whole transcript.
        let existing = resume_session_id
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .or_else(|| saved_id.as_deref().map(str::to_string));
        let session_id = match resume_session_id
            .filter(|id| !id.is_empty())
            .or(saved_id.as_deref())
        {
            Some(id) => id.to_string(),
            None => {
                let title = self.title.lock().unwrap_or_else(|p| p.into_inner()).clone();
                gateway.start_session(title.as_deref()).await?
            }
        };
        *saved_id = Some(session_id.clone());
        let prompt = match existing {
            Some(_) => build_followup_prompt(messages),
            None => build_prompt(messages, tools, system),
        };
        if prompt.trim().is_empty() {
            drop(saved_id);
            anyhow::bail!("Muse needs a non-empty message to answer.");
        }

        let reply = gateway
            .send_and_wait(&prompt, Some(&session_id), MAX_REPLY_WAIT)
            .await;
        drop(saved_id);
        let reply = reply?;

        // Turn the agent's structured tool request into the local tool-call
        // events Alphacode's agent loop already understands. Alphacode then runs
        // the tool itself, under its own permission and validation rules, and
        // feeds the result back on the next turn.
        let mut events: Vec<Result<StreamEvent>> =
            vec![Ok(StreamEvent::SessionId(session_id.clone()))];
        match parse_tool_request(&reply) {
            Some((name, input)) => {
                events.push(Ok(StreamEvent::ToolUseStart {
                    id: format!("muse-{}", uuid::Uuid::new_v4()),
                    name,
                }));
                events.push(Ok(StreamEvent::ToolInputDelta(input.to_string())));
                events.push(Ok(StreamEvent::ToolUseEnd));
            }
            None => {
                events.push(Ok(StreamEvent::TextDelta(reply)));
            }
        }
        // Every provider stream must end with an explicit completion marker, or
        // the agent loop treats the turn as truncated ("Unexpected EOF").
        let stop_reason = if matches!(events.last(), Some(Ok(StreamEvent::ToolUseEnd))) {
            // A tool request continues the turn after Alphacode runs the tool.
            "tool_use"
        } else {
            "end_turn"
        };
        events.push(Ok(StreamEvent::MessageEnd {
            stop_reason: Some(stop_reason.to_string()),
        }));
        Ok(Box::pin(futures::stream::iter(events)))
    }

    fn name(&self) -> &str {
        "muse"
    }

    fn display_name(&self) -> String {
        "Muse.ai".to_string()
    }

    fn model(&self) -> String {
        MODEL_ID.to_string()
    }

    fn model_routes(&self) -> Vec<ModelRoute> {
        vec![ModelRoute {
            model: MODEL_ID.to_string(),
            provider: self.display_name(),
            // Marked `muse` so routing keeps the `muse:` transport prefix
            // instead of falling back to a bare model name (OpenRouter).
            api_method: TRANSPORT_KEY.to_string(),
            available: true,
            detail: "Stateful personal agent on your Muse VM".to_string(),
            cheapness: None,
        }]
    }

    fn set_model(&self, model: &str) -> Result<()> {
        // Accept the display name, the transport key, and the routed spec form
        // (`muse:Muse Assistant`) that the picker emits.
        let bare = model.trim();
        let bare = bare.strip_prefix("muse:").unwrap_or(bare).trim();
        let matches = bare.eq_ignore_ascii_case(MODEL_ID)
            || bare.eq_ignore_ascii_case(TRANSPORT_KEY)
            || bare.eq_ignore_ascii_case("muse assistant");
        if matches {
            return Ok(());
        }
        anyhow::bail!("Muse.ai exposes one agent, '{MODEL_ID}'. Select it from /model.")
    }

    fn fork(&self) -> std::sync::Arc<dyn Provider> {
        // Preserve configuration the original carries: `title` is the only
        // configurable field `new()` defaults (the remote session id is
        // per-conversation state and intentionally not shared with a fork).
        let forked = MuseProvider::new();
        *forked.title.lock().unwrap_or_else(|p| p.into_inner()) =
            self.title.lock().unwrap_or_else(|p| p.into_inner()).clone();
        std::sync::Arc::new(forked)
    }

    fn fork_for_decisions(&self) -> Option<std::sync::Arc<dyn Provider>> {
        Some(self.fork())
    }

    /// Muse never executes Alphacode's tools itself: Alphacode receives a
    /// structured request and runs the tool locally.
    fn handles_tools_internally(&self) -> bool {
        false
    }

    fn fork_for_new_session(&self) -> std::sync::Arc<dyn Provider> {
        self.fork()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_identity_is_stable() {
        let provider = MuseProvider::new();
        assert_eq!(provider.name(), "muse");
        assert_eq!(provider.display_name(), "Muse.ai");
        assert_eq!(provider.model(), MODEL_ID);
        assert_eq!(provider.model(), "Muse Assistant");
        assert!(provider.remote_session_id().is_none());
    }

    #[test]
    fn model_routes_advertise_one_agent_on_the_muse_transport() {
        let provider = MuseProvider::new();
        let routes = provider.model_routes();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].model, "Muse Assistant");
        // The transport key must survive so routing keeps the `muse:` prefix
        // instead of a bare name that resolves to OpenRouter.
        assert_eq!(routes[0].api_method, "muse");
        assert!(routes[0].available);
    }

    #[test]
    fn set_model_accepts_the_name_the_key_and_the_routed_spec() {
        let provider = MuseProvider::new();
        for accepted in [
            "Muse Assistant",
            "muse assistant",
            "muse",
            "muse:Muse Assistant",
        ] {
            assert!(
                provider.set_model(accepted).is_ok(),
                "{accepted:?} should be accepted"
            );
        }
        assert!(provider.set_model("gpt-5").is_err());
    }

    #[test]
    fn muse_never_handles_tools_internally() {
        // Alphacode must own tool execution so permissions and validation apply.
        assert!(!MuseProvider::new().handles_tools_internally());
    }
}
