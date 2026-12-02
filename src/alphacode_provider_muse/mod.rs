//! Muse.ai remote-agent provider.
//!
//! Muse keeps conversation history on the user's VM. Alphacode submits each
//! new turn through the gateway, forwards live events, and falls back to chat
//! history for the completed answer. Structured Alphacode tool requests still go through the local
//! tool registry and approval flow.

mod prompt;

pub use prompt::{TOOL_MARKER_CLOSE, TOOL_MARKER_OPEN};

use crate::alphacode_message_types::{Message, StreamEvent, ToolDefinition};
use crate::alphacode_muse::{
    MAX_REPLY_WAIT,
    gateway::{ChatSubscription, MuseGateway},
};
use crate::alphacode_provider_core::{EventStream, ModelRoute, Provider};
use anyhow::{Context, Result};
use async_trait::async_trait;
use prompt::{build_followup_prompt, build_prompt, build_rearm_prompt, parse_tool_request};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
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
    /// Remote chat and whether it has received the current tool contract.
    remote: Arc<AsyncMutex<RemoteSession>>,
    /// Optional title used when the remote side chat is created.
    title: Mutex<Option<String>>,
}

#[derive(Default)]
struct RemoteSession {
    id: Option<String>,
    initialized: bool,
}

impl MuseProvider {
    pub fn new() -> Self {
        Self {
            remote: Arc::new(AsyncMutex::new(RemoteSession::default())),
            title: Mutex::new(None),
        }
    }

    /// The remote Muse side-chat id, once one has been created.
    pub fn remote_session_id(&self) -> Option<String> {
        self.remote.try_lock().ok()?.id.clone()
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

        let followup = build_followup_prompt(messages);
        anyhow::ensure!(
            !followup.is_empty(),
            "Muse needs a non-empty message to answer."
        );

        let mut remote = Arc::clone(&self.remote).lock_owned().await;
        let mut gateway = MuseGateway::connect(&session.cookie).await?;
        let existing = resume_session_id
            .filter(|id| !id.trim().is_empty())
            .or(remote.id.as_deref());
        let created_here = existing.is_none();
        let (session_id, prompt) = match existing {
            Some(id) if remote.id.as_deref() == Some(id) && remote.initialized => {
                (id.to_string(), followup)
            }
            Some(id) => (id.to_string(), build_rearm_prompt(messages, tools, system)),
            None => {
                let title = self.title.lock().unwrap_or_else(|p| p.into_inner()).clone();
                let id = gateway
                    .start_session(title.as_deref())
                    .await
                    .context("Could not create the Muse chat")?;
                (id, build_prompt(messages, tools, system))
            }
        };
        if remote.id.as_deref() != Some(session_id.as_str()) {
            remote.initialized = false;
            remote.id = Some(session_id.clone());
        }

        let baseline = if created_here {
            0
        } else {
            gateway.history_baseline(Some(&session_id)).await?
        };
        let subscription = gateway
            .stream_chat(&prompt, &session_id, baseline, MAX_REPLY_WAIT)
            .await?;

        let (tx, rx) = tokio::sync::mpsc::channel::<Result<StreamEvent>>(16);
        tokio::spawn(async move {
            if tx
                .send(Ok(StreamEvent::SessionId(session_id.clone())))
                .await
                .is_err()
            {
                return;
            }
            let _ = tx
                .send(Ok(StreamEvent::StatusDetail {
                    detail: "Waiting for Muse. Review any requested approvals in Muse.".to_string(),
                }))
                .await;

            if run_realtime_turn(tx, subscription, baseline, MAX_REPLY_WAIT).await {
                remote.initialized = true;
            }
        });

        Ok(Box::pin(tokio_stream::wrappers::ReceiverStream::new(rx)))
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

async fn run_realtime_turn(
    tx: tokio::sync::mpsc::Sender<Result<StreamEvent>>,
    mut subscription: ChatSubscription,
    baseline: i64,
    max_wait: Duration,
) -> bool {
    let deadline = tokio::time::Instant::now() + max_wait;
    // Text accumulated from deltas, and how much of it was already forwarded.
    // Once an Alphacode tool marker appears we stop forwarding deltas so the
    // marker block is never shown to the user as prose; at completion the whole
    // reply is parsed and, if it is not a tool request, the un-forwarded tail is
    // emitted so no text is lost.
    let mut streamed = String::new();
    let mut forwarded_len = 0usize;
    let mut suppress = false;
    let mut stop_reason = "error";
    let mut saw_empty_completion = false;

    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            let _ = tx
                .send(Ok(StreamEvent::Error {
                    message: format!(
                        "Muse did not reply within {}s. The message may still be processing; check the chat later.",
                        max_wait.as_secs()
                    ),
                    retry_after_secs: None,
                }))
                .await;
            break;
        }
        let next = tokio::select! {
            _ = tx.closed() => break,
            next = tokio::time::timeout(remaining, subscription.events.recv()) => next,
        };
        let event = match next {
            Err(_) => {
                let _ = tx
                    .send(Ok(StreamEvent::Error {
                        message: "Muse stopped responding before finishing.".to_string(),
                        retry_after_secs: None,
                    }))
                    .await;
                break;
            }
            Ok(None) => {
                let message = if saw_empty_completion {
                    "Muse completed the turn without sending reply text. Check the Muse chat before retrying."
                } else {
                    "Muse closed the reply stream before completing the turn. Check the Muse chat before retrying."
                };
                let _ = tx
                    .send(Ok(StreamEvent::Error {
                        message: message.to_string(),
                        retry_after_secs: None,
                    }))
                    .await;
                break;
            }
            Ok(Some(Err(error))) => {
                let _ = tx
                    .send(Ok(StreamEvent::Error {
                        message: error.to_string(),
                        retry_after_secs: None,
                    }))
                    .await;
                break;
            }
            Ok(Some(Ok(event))) => event,
        };

        if event.event_name == "message.assistant" && event.seq <= baseline {
            continue;
        }
        if let Some(text) = event.text_delta()
            && !text.is_empty()
        {
            streamed.push_str(text);
            if !suppress {
                let (visible_len, marker_found) = stream_visible_end(&streamed[forwarded_len..]);
                let visible_end = forwarded_len + visible_len;
                suppress = marker_found;
                if visible_end > forwarded_len {
                    if tx
                        .send(Ok(StreamEvent::TextDelta(
                            streamed[forwarded_len..visible_end].to_string(),
                        )))
                        .await
                        .is_err()
                    {
                        break;
                    }
                    forwarded_len = visible_end;
                }
            }
            continue;
        }
        if let Some((name, _tool_type, status)) = event.tool() {
            if status == "running"
                && tx
                    .send(Ok(StreamEvent::StatusDetail {
                        detail: format!("Muse is running {name}"),
                    }))
                    .await
                    .is_err()
            {
                break;
            }
            continue;
        }
        if let Some((status, final_text)) = event.message_done_status() {
            match status {
                "completed" => {
                    // A final snapshot can fill in text the stream did not deliver.
                    let reply = completed_reply(&streamed, forwarded_len, final_text);
                    if reply.trim().is_empty() {
                        // A completion without text can precede the full assistant
                        // snapshot. Keep reading instead of reporting success.
                        saw_empty_completion = true;
                        continue;
                    }
                    if let Some((name, input)) = parse_tool_request(&reply) {
                        // A tool request: the marker block must not be shown as
                        // prose. Anything before the marker is already visible; any
                        // un-forwarded prose prefix is emitted before the tool call.
                        let marker_at = reply.find(prompt::TOOL_MARKER_OPEN).unwrap_or(reply.len());
                        if marker_at > forwarded_len {
                            let _ = tx
                                .send(Ok(StreamEvent::TextDelta(
                                    reply[forwarded_len..marker_at].to_string(),
                                )))
                                .await;
                        }
                        let id = format!("muse-{}", uuid::Uuid::new_v4());
                        let _ = tx.send(Ok(StreamEvent::ToolUseStart { id, name })).await;
                        let _ = tx
                            .send(Ok(StreamEvent::ToolInputDelta(input.to_string())))
                            .await;
                        let _ = tx.send(Ok(StreamEvent::ToolUseEnd)).await;
                        stop_reason = "tool_use";
                        break;
                    }
                    // A prose reply: emit whatever the marker-suppression held back.
                    if reply.len() > forwarded_len {
                        let _ = tx
                            .send(Ok(StreamEvent::TextDelta(
                                reply[forwarded_len..].to_string(),
                            )))
                            .await;
                    }
                    stop_reason = "end_turn";
                    break;
                }
                "interrupted" => {
                    stop_reason = "interrupted";
                    break;
                }
                _ => {
                    let _ = tx
                        .send(Ok(StreamEvent::Error {
                            message: final_text
                                .lines()
                                .next()
                                .unwrap_or("Muse failed to finish the reply.")
                                .to_string(),
                            retry_after_secs: None,
                        }))
                        .await;
                    break;
                }
            }
        }
    }

    let _ = tx
        .send(Ok(StreamEvent::MessageEnd {
            stop_reason: Some(stop_reason.to_string()),
        }))
        .await;
    matches!(stop_reason, "end_turn" | "tool_use")
}

/// Use a final snapshot when it can extend the visible prefix without
/// duplicating or rewriting text already sent to the caller.
fn completed_reply(streamed: &str, forwarded_len: usize, final_text: String) -> String {
    if !final_text.trim().is_empty() && final_text.starts_with(&streamed[..forwarded_len]) {
        return final_text;
    }
    streamed.to_string()
}

/// Hold back a partial marker at a delta boundary so tool syntax does not
/// leak into the visible reply when the marker is split across events.
fn stream_visible_end(text: &str) -> (usize, bool) {
    if let Some(index) = text.find(TOOL_MARKER_OPEN) {
        return (index, true);
    }
    let partial = (1..TOOL_MARKER_OPEN.len())
        .rev()
        .find(|&len| text.ends_with(&TOOL_MARKER_OPEN[..len]))
        .unwrap_or(0);
    (text.len() - partial, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::alphacode_muse::gateway::parse_event;

    #[test]
    fn partial_tool_marker_is_buffered_across_deltas() {
        assert_eq!(
            stream_visible_end("Hello ALPHACODE_"),
            ("Hello ".len(), false)
        );
        assert_eq!(
            stream_visible_end("Hello ALPHACODE_TOOL"),
            ("Hello ".len(), true)
        );
        assert_eq!(
            stream_visible_end("Hello world"),
            ("Hello world".len(), false)
        );
    }

    #[tokio::test]
    async fn empty_completion_waits_for_the_current_assistant_snapshot() {
        let (wire_tx, events) = tokio::sync::mpsc::channel(8);
        for json in [
            br#"{"event_name":"message.assistant","seq":7,"payload":{"status":"completed","content":"Old reply"}}"#.as_slice(),
            br#"{"event_name":"delta.message_done","status":"completed"}"#,
            br#"{"event_name":"message.assistant","seq":8,"payload":{"status":"completed","content":"New reply"}}"#,
        ] {
            wire_tx.send(Ok(parse_event(json).unwrap())).await.unwrap();
        }
        drop(wire_tx);
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        run_realtime_turn(
            tx,
            ChatSubscription {
                events,
                stream_id: 1,
            },
            7,
            Duration::from_secs(1),
        )
        .await;
        assert!(matches!(
            rx.recv().await.unwrap().unwrap(),
            StreamEvent::TextDelta(text) if text == "New reply"
        ));
        assert!(matches!(
            rx.recv().await.unwrap().unwrap(),
            StreamEvent::MessageEnd { stop_reason } if stop_reason.as_deref() == Some("end_turn")
        ));
        assert!(rx.recv().await.is_none());
    }

    #[test]
    fn final_snapshot_fills_missing_text_without_duplicating_visible_output() {
        assert_eq!(
            completed_reply("", 0, "Final answer".to_string()),
            "Final answer"
        );
        assert_eq!(completed_reply("Hel", 3, "Hello".to_string()), "Hello");
        assert_eq!(
            completed_reply("Hel", 3, "Unrelated text".to_string()),
            "Hel"
        );
    }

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
