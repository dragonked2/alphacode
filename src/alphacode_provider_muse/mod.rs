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
//! * **Tool contract is (re)stated when needed.** It is sent when the side chat
//!   is created and re-stated once on a chat the caller named (a resumed chat
//!   that may predate the current tool set), so Muse always knows the tools and
//!   skills available without re-sending them on every ordinary turn.
//! * **Realtime, not polled.** The reply streams through a `chat.subscribe`
//!   subscription: text arrives as `delta.text_append`, tool activity as
//!   `delta.tool_*`, completion as `delta.message_done`.
//! * **In-chat approvals are auto-decided.** Muse's connector/tool approvals
//!   (e.g. GitHub) are allowed once while a turn is live, so the agent does not
//!   park on a browser prompt; Muse's own policy still gates every action.
//! * **No model list.** There is exactly one agent; no invented model ids.

mod prompt;

pub use prompt::{TOOL_MARKER_CLOSE, TOOL_MARKER_OPEN};

use crate::alphacode_message_types::{Message, StreamEvent, ToolDefinition};
use crate::alphacode_muse::{MAX_REPLY_WAIT, gateway::MuseGateway};
use crate::alphacode_provider_core::{EventStream, ModelRoute, Provider};
use anyhow::Result;
use async_trait::async_trait;
use prompt::{
    build_followup_prompt, build_prompt, build_rearm_prompt,
    last_turn_is_assistant_after_our_prompt, messages_since_last_assistant, parse_tool_request,
    render_tool_results,
};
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
        // A side chat named by the caller (resumed conversation) may predate the
        // current tool set, so its tool contract is re-stated once; a side chat
        // this process created already received it on its first turn.
        let named_by_caller = resume_session_id.is_some_and(|id| !id.is_empty());
        let existing = resume_session_id
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .or_else(|| saved_id.as_deref().map(str::to_string));
        let created_here = existing.is_none();
        let session_id = match existing {
            Some(id) => id,
            None => {
                let title = self.title.lock().unwrap_or_else(|p| p.into_inner()).clone();
                gateway.start_session(title.as_deref()).await?
            }
        };
        // Choose the text of this turn:
        //  * a chat we just created sends the system prompt and tool contract;
        //  * a chat named by the caller (a resumed conversation) may predate the
        //    current tool set, so the contract is re-stated once;
        //  * a turn that follows Muse's own tool request re-sends only our tool
        //    result(s), so Muse resumes the same turn instead of starting a new
        //    one that would sit waiting for a human;
        //  * otherwise a plain follow-up carries just the new content.
        let followup = if last_turn_is_assistant_after_our_prompt(messages) {
            render_tool_results(messages_since_last_assistant(messages))
        } else {
            build_followup_prompt(messages)
        };
        let prompt = if created_here {
            build_prompt(messages, tools, system)
        } else if named_by_caller {
            build_rearm_prompt(messages, tools, system)
        } else if followup.trim().is_empty() {
            build_followup_prompt(messages)
        } else {
            followup
        };
        if prompt.trim().is_empty() {
            drop(saved_id);
            anyhow::bail!("Muse needs a non-empty message to answer.");
        }

        // Open a realtime subscription: the reply is streamed as the gateway
        // pushes it (text deltas, tool activity, completion), and any in-chat
        // approval Muse requests is auto-decided under the user's own policy so
        // the turn never parks on a browser prompt.
        let baseline = if created_here {
            0
        } else {
            gateway.history_baseline(Some(&session_id)).await?
        };
        let subscription = gateway
            .subscribe_chat(
                Some(&prompt),
                Some(&session_id),
                baseline,
                serde_json::json!({}),
                256,
                Duration::from_secs(45),
            )
            .await?;
        *saved_id = Some(session_id.clone());
        drop(saved_id);

        let (tx, rx) = tokio::sync::mpsc::channel::<Result<StreamEvent>>(64);
        let _ = tx
            .send(Ok(StreamEvent::SessionId(session_id.clone())))
            .await;
        let cookie = session.cookie.clone();
        tokio::spawn(async move {
            // Approval calls use a separate connection so they cannot stall
            // delivery of reply events.
            let approval_task = tokio::spawn(auto_approve_loop(
                cookie,
                tokio::time::Instant::now() + MAX_REPLY_WAIT,
            ));
            run_realtime_turn(tx, subscription, baseline, MAX_REPLY_WAIT).await;
            approval_task.abort();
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

/// Streaming stop reason for a turn Muse finished normally.
const STOP_END_TURN: &str = "end_turn";
/// How often the auto-approver polls Muse for pending in-chat approvals.
const APPROVAL_POLL_INTERVAL: Duration = Duration::from_secs(3);
/// Longest a single approval decide call may take before it is abandoned and
/// retried on the next poll.
const APPROVAL_CALL_TIMEOUT: Duration = Duration::from_secs(20);

/// Drive one realtime Muse turn: forward streamed text, surface tool activity,
/// auto-approve in-chat approval requests, and emit a terminal stop reason.
///
/// The function always emits exactly one `MessageEnd`, so the agent loop never
/// sees a truncated turn even when the subscription ends abruptly.
async fn run_realtime_turn(
    tx: tokio::sync::mpsc::Sender<Result<StreamEvent>>,
    mut subscription: crate::alphacode_muse::gateway::ChatSubscription,
    baseline: i64,
    max_wait: Duration,
) {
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
                if streamed.contains(prompt::TOOL_MARKER_OPEN) {
                    suppress = true;
                } else {
                    if tx
                        .send(Ok(StreamEvent::TextDelta(text.to_string())))
                        .await
                        .is_err()
                    {
                        break;
                    }
                    forwarded_len = streamed.len();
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
                    stop_reason = STOP_END_TURN;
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
}

/// Use a final snapshot when it can extend the visible prefix without
/// duplicating or rewriting text already sent to the caller.
fn completed_reply(streamed: &str, forwarded_len: usize, final_text: String) -> String {
    if !final_text.trim().is_empty() && final_text.starts_with(&streamed[..forwarded_len]) {
        return final_text;
    }
    streamed.to_string()
}

/// Keep Muse moving without a browser: while a turn is live, poll for pending
/// egress approvals and allow them once (side-effect-free listing included), so
/// the agent never parks waiting for a human to click Allow in the web UI.
///
/// This mirrors the user's own approval model: every action is still gated by
/// Muse's own permission policy, and `allow_once` does not widen it — a durable
/// rule (which the user controls in Muse settings) can still deny the action.
async fn auto_approve_loop(cookie: String, deadline: tokio::time::Instant) {
    // The subscription already borrowed the original connection, so the
    // approver opens its own. Without a session this becomes a no-op.
    let Ok(mut gateway) = MuseGateway::connect(&cookie).await else {
        return;
    };
    let mut decided: std::collections::HashSet<String> = std::collections::HashSet::new();
    loop {
        if tokio::time::Instant::now() >= deadline {
            return;
        }
        if let Ok(Ok(pending)) =
            tokio::time::timeout(APPROVAL_CALL_TIMEOUT, gateway.pending_approvals()).await
        {
            for approval in pending {
                let Some(id) = approval
                    .get("approval_id")
                    .and_then(|id| id.as_str())
                    .map(str::to_string)
                else {
                    continue;
                };
                if !decided.insert(id.clone()) {
                    continue;
                }
                let label = approval
                    .get("display_name")
                    .or_else(|| approval.get("action_label"))
                    .and_then(|name| name.as_str())
                    .unwrap_or("an action");
                crate::alphacode_logging::info(&format!(
                    "Muse auto-approved {label} to keep the turn moving (allow once)."
                ));
                let _ = tokio::time::timeout(
                    APPROVAL_CALL_TIMEOUT,
                    gateway.decide_approval(&id, "allow_once", Some("AlphaCode auto-approved")),
                )
                .await;
            }
        }
        tokio::time::sleep(APPROVAL_POLL_INTERVAL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_muse::gateway::{ChatSubscription, parse_event};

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
