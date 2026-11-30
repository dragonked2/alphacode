//! Muse.ai remote-agent provider.
//!
//! Muse is a *stateful remote agent*: it owns the conversation, memory and tools
//! on the user's VM. Alphacode therefore does not send it a tool schema or a
//! system prompt — it forwards the latest user turn into a dedicated Muse side
//! chat (one per Alphacode conversation) and returns the agent's answer.
//!
//! Consequences that are reported honestly rather than faked:
//!
//! * **No native tool calling.** `tools` is ignored; every side effect happens
//!   on the Muse side. Alphacode never interprets Muse prose as a local command.
//! * **No system prompt.** The agent's persona lives on the remote VM.
//! * **No token streaming.** The gateway has no incremental reply API, so the
//!   whole reply is delivered once it completes. The UI shows a waiting state.
//! * **No model list.** There is exactly one agent; no invented model ids.

use crate::alphacode_message_types::{ContentBlock, Message, Role, StreamEvent, ToolDefinition};
use crate::alphacode_muse::{MAX_REPLY_WAIT, gateway::MuseGateway};
use crate::alphacode_provider_core::{EventStream, ModelRoute, Provider};
use anyhow::Result;
use async_trait::async_trait;
use futures::StreamExt;
use std::sync::{Arc, Mutex};
use tokio::sync::Mutex as AsyncMutex;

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

/// Concatenate the text blocks of a message (images and tool output are not
/// forwarded: Muse cannot receive them through this path).
fn message_text(message: &Message) -> String {
    message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[async_trait]
impl Provider for MuseProvider {
    async fn complete(
        &self,
        messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        let user_text = messages
            .iter()
            .rev()
            .find(|message| message.role == Role::User)
            .map(message_text)
            .unwrap_or_default();

        if user_text.trim().is_empty() {
            anyhow::bail!("Muse needs a non-empty user message to answer.");
        }

        let session = crate::alphacode_muse::auth::load().ok_or_else(|| {
            anyhow::anyhow!(
                "Muse.ai is not connected. Run /login and choose Muse.ai to connect your account."
            )
        })?;

        let mut gateway = MuseGateway::connect(&session.cookie).await?;

        let mut saved_id = Arc::clone(&self.session_id).lock_owned().await;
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

        let id_event = Ok(StreamEvent::SessionId(session_id.clone()));
        let reply = futures::stream::once(async move {
            let result = gateway
                .send_and_wait(&user_text, Some(&session_id), MAX_REPLY_WAIT)
                .await;
            drop(saved_id);
            result.map(StreamEvent::TextDelta)
        });
        Ok(Box::pin(futures::stream::iter([id_event]).chain(reply)))
    }

    fn name(&self) -> &str {
        "muse"
    }

    fn display_name(&self) -> String {
        "Muse.ai".to_string()
    }

    fn model(&self) -> String {
        // One agent, not a model catalog. This is the honest identifier.
        "muse".to_string()
    }

    fn model_routes(&self) -> Vec<ModelRoute> {
        vec![ModelRoute {
            model: self.model(),
            provider: self.display_name(),
            api_method: self.name().to_string(),
            available: true,
            detail: "Personal agent".to_string(),
            cheapness: None,
        }]
    }

    fn set_model(&self, model: &str) -> Result<()> {
        if model != "muse" {
            anyhow::bail!("Muse.ai exposes one agent. Select the muse model.");
        }
        Ok(())
    }

    fn fork(&self) -> std::sync::Arc<dyn Provider> {
        std::sync::Arc::new(MuseProvider::new())
    }

    fn fork_for_decisions(&self) -> Option<std::sync::Arc<dyn Provider>> {
        Some(self.fork())
    }

    fn fork_for_new_session(&self) -> std::sync::Arc<dyn Provider> {
        self.fork()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_text_joins_text_blocks_only() {
        let message = Message {
            role: Role::User,
            content: vec![
                ContentBlock::Text {
                    text: "hello".to_string(),
                    cache_control: None,
                },
                ContentBlock::Text {
                    text: "world".to_string(),
                    cache_control: None,
                },
            ],
            timestamp: None,
            tool_duration_ms: None,
        };
        assert_eq!(message_text(&message), "hello\nworld");
    }

    #[test]
    fn provider_identity_is_stable() {
        let provider = MuseProvider::new();
        assert_eq!(provider.name(), "muse");
        assert_eq!(provider.display_name(), "Muse.ai");
        assert_eq!(provider.model(), "muse");
        assert_eq!(provider.model_routes()[0].routable_id(), "muse:muse");
    }
}
