//! Owned events.
use super::*;

pub(super) async fn connect_owned_chat(
    working_dir: Option<String>,
    resume: Option<String>,
) -> Result<(BridgeSocketClient, String)> {
    let working_dir = working_dir
        .as_deref()
        .and_then(normalize_existing_dir)
        .filter(|dir| !is_program_install_dir(Path::new(dir)))
        .context("Open a project folder first before starting or resuming a chat")?;
    if !crate::server_spawn::is_running().await {
        tokio::time::timeout(
            Duration::from_secs(30),
            crate::server_spawn::spawn_default_server(),
        )
        .await
        .context("AlphaCode server startup timed out")??;
    }
    // The server answers "already live" with a retry hint while it is still releasing the previous
    // connection to this session (a chat that was just evicted, or a clear that has not finished
    // unwinding). Honour it a few times instead of surfacing the race to the user.
    const MAX_ATTACH_ATTEMPTS: u32 = 5;
    // The whole attach, retries included, must finish before the GUI gives up on the request (30s), so a
    // session that never lets go surfaces a clear error instead of a generic "Request timed out".
    const ATTACH_BUDGET: Duration = Duration::from_secs(24);
    let attach = async {
        let mut attempt = 0;
        loop {
            attempt += 1;
            match connect_owned_chat_once(working_dir.clone(), resume.clone()).await {
                Err(error) if attempt < MAX_ATTACH_ATTEMPTS => {
                    let Some(retry) = error.downcast_ref::<AttachRetry>() else {
                        return Err(error);
                    };
                    tokio::time::sleep(Duration::from_secs(retry.0.clamp(1, 3))).await;
                }
                result => return result,
            }
        }
    };
    tokio::time::timeout(ATTACH_BUDGET, attach).await.map_err(|_| {
        anyhow::anyhow!(
            "This chat is still busy in the background and could not be reopened yet. Try again in a moment."
        )
    })?
}

/// The server asked the client to try attaching again shortly.
#[derive(Debug)]
struct AttachRetry(u64, String);

impl std::fmt::Display for AttachRetry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.1)
    }
}

impl std::error::Error for AttachRetry {}

async fn connect_owned_chat_once(
    working_dir: String,
    resume: Option<String>,
) -> Result<(BridgeSocketClient, String)> {
    let mut client = BridgeSocketClient::connect()
        .await
        .context("Could not connect to AlphaCode")?;
    let request_id = client.subscribe(working_dir, resume.clone()).await?;
    let session_id = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match client.read_event().await? {
                ServerEvent::SessionId { session_id } | ServerEvent::History { session_id, .. }
                    if resume
                        .as_ref()
                        .is_none_or(|expected| expected == &session_id) =>
                {
                    return Ok::<_, anyhow::Error>(session_id);
                }
                ServerEvent::Error {
                    id,
                    message,
                    retry_after_secs,
                } if id == request_id => {
                    return Err(match retry_after_secs {
                        Some(secs) if message.contains("already live") => {
                            anyhow::Error::new(AttachRetry(secs, message))
                        }
                        _ => anyhow::anyhow!("{message}"),
                    });
                }
                _ => {}
            }
        }
    })
    .await
    .context("AlphaCode GUI session startup timed out")??;
    Ok((client, session_id))
}

/// Cap on retained live tool cards. Enforced on *every* push path:
/// previously only ToolStart capped, so ToolExec/ToolDone for unknown
/// ids grew the vec (and every 10 Hz snapshot) without bound.
const MAX_LIVE_TOOLS: usize = 64;

fn push_live_tool(tools: &mut Vec<LiveToolCall>, tool: LiveToolCall) {
    tools.push(tool);
    while tools.len() > MAX_LIVE_TOOLS {
        tools.remove(0);
    }
}

pub(super) fn apply_owned_server_event(
    state: &Arc<Mutex<OwnedChat>>,
    event: ServerEvent,
) -> Option<ServerEvent> {
    let mut guard = state.lock().unwrap_or_else(|error| error.into_inner());
    if guard.busy
        && matches!(
            &event,
            ServerEvent::TextDelta { .. }
                | ServerEvent::TextReplace { .. }
                | ServerEvent::ReasoningDelta { .. }
                | ServerEvent::ReasoningDone { .. }
                | ServerEvent::ToolStart { .. }
                | ServerEvent::ToolInput { .. }
                | ServerEvent::ToolExec { .. }
                | ServerEvent::ToolDone { .. }
                | ServerEvent::GeneratedImage { .. }
                | ServerEvent::RetryRollback { .. }
                | ServerEvent::ConnectionPhase { .. }
                | ServerEvent::StatusDetail { .. }
        )
    {
        guard.notify_live_change();
    }
    match event {
        ServerEvent::TextDelta { text } => {
            if guard.api_call_started_at.is_none() {
                guard.api_call_started_at = Some(Instant::now());
            }
            guard.resume_generation_rate();
            if guard.generation_rate_estimated {
                guard.generation_output_tokens = guard
                    .generation_output_tokens
                    .saturating_add((text.len() as u64).saturating_add(3) / 4);
            } else {
                // First streamed token of the call: open the estimated rate
                // window (begin_generation_call sets estimated=true and resets
                // the reported-token baseline), then accumulate against it.
                // refresh_generation_rate() reads the real window, so the
                // first-token wait and tool time stay out of the displayed rate.
                guard.begin_generation_call();
                guard.generation_output_tokens = guard
                    .generation_output_tokens
                    .saturating_add((text.len() as u64).saturating_add(3) / 4);
            }
            guard.refresh_generation_rate();
            guard.push_reply_delta(&text);
            guard.live_status_detail = None;
            guard.detail = "Writing a response…".to_string();
            None
        }
        ServerEvent::TextReplace { text } => {
            guard.replace_reply_delta(&text);
            None
        }
        ServerEvent::ReasoningDelta { text } => {
            if guard.api_call_started_at.is_none() {
                guard.api_call_started_at = Some(Instant::now());
            }
            guard.resume_generation_rate();
            if guard.generation_rate_estimated {
                guard.generation_output_tokens = guard
                    .generation_output_tokens
                    .saturating_add((text.len() as u64).saturating_add(3) / 4);
            } else {
                guard.begin_generation_call();
                guard.generation_output_tokens = guard
                    .generation_output_tokens
                    .saturating_add((text.len() as u64).saturating_add(3) / 4);
            }
            guard.refresh_generation_rate();
            append_bounded_amortized(
                &mut guard.live_thinking.text,
                &text,
                MAX_THINKING_BYTES.saturating_sub(LIVE_TEXT_TRIM_SLACK_BYTES),
                LIVE_TEXT_TRIM_SLACK_BYTES,
            );
            guard.live_thinking.active = true;
            guard.live_status_detail = None;
            guard.detail = "Thinking…".to_string();
            None
        }
        ServerEvent::ReasoningDone { duration_secs } => {
            guard.live_thinking.active = false;
            guard.live_thinking.duration_secs = duration_secs;
            None
        }
        ServerEvent::ToolStart { id, name } => {
            guard.pause_generation_rate();
            guard.note_reply_tool_boundary();
            guard.live_status_detail = None;
            guard.detail = format!("Preparing {name}");
            if let Some(existing) = guard.live_tools.iter_mut().find(|t| t.id == id) {
                existing.name = name;
                existing.status = "pending".to_string();
            } else {
                push_live_tool(
                    &mut guard.live_tools,
                    LiveToolCall {
                        id,
                        name,
                        args_raw: String::new(),
                        args: None,
                        output: String::new(),
                        error: None,
                        metadata: None,
                        status: "pending".to_string(),
                    },
                );
            }
            None
        }
        ServerEvent::ToolInput { delta } => {
            if let Some(tool) = guard.live_tools.last_mut() {
                append_bounded(&mut tool.args_raw, &delta, MAX_TOOL_ARGS_BYTES);
                if let Ok(parsed) = serde_json::from_str::<Value>(&tool.args_raw) {
                    tool.args = Some(parsed);
                }
            }
            None
        }
        ServerEvent::ToolExec { id, name } => {
            guard.detail = format!("Running {name}");
            if let Some(existing) = guard.live_tools.iter_mut().find(|t| t.id == id) {
                existing.name = name;
                existing.status = "running".to_string();
                if existing.args.is_none()
                    && !existing.args_raw.is_empty()
                    && let Ok(parsed) = serde_json::from_str::<Value>(&existing.args_raw)
                {
                    existing.args = Some(parsed);
                }
            } else {
                push_live_tool(
                    &mut guard.live_tools,
                    LiveToolCall {
                        id,
                        name,
                        args_raw: String::new(),
                        args: None,
                        output: String::new(),
                        error: None,
                        metadata: None,
                        status: "running".to_string(),
                    },
                );
            }
            None
        }
        ServerEvent::ToolDone {
            id,
            name,
            output,
            error,
            metadata,
        } => {
            guard.pause_generation_rate();
            let status = if error.is_some() { "error" } else { "done" }.to_string();
            let cleaned_output = display_text(&output, MAX_TOOL_OUTPUT_BYTES);
            if let Some(existing) = guard.live_tools.iter_mut().find(|t| t.id == id) {
                existing.name = name;
                existing.output = cleaned_output;
                existing.error = error;
                existing.metadata = metadata;
                existing.status = status;
            } else {
                push_live_tool(
                    &mut guard.live_tools,
                    LiveToolCall {
                        id,
                        name,
                        args_raw: String::new(),
                        args: None,
                        output: cleaned_output,
                        error,
                        metadata,
                        status,
                    },
                );
            }
            None
        }
        ServerEvent::SidePaneImages { images, .. } => {
            guard.side_pane_images = images
                .into_iter()
                .filter_map(|img| serde_json::to_value(img).ok())
                .collect();
            None
        }
        ServerEvent::GeneratedImage {
            id,
            path,
            metadata_path,
            output_format,
            revised_prompt,
        } => {
            guard.generated_images.push(json!({
                "id": id,
                "path": path,
                "metadata_path": metadata_path,
                "output_format": output_format,
                "revised_prompt": revised_prompt,
            }));
            if guard.generated_images.len() > 20 {
                guard.generated_images.remove(0);
            }
            None
        }
        ServerEvent::TokenUsage {
            input,
            output,
            cache_read_input,
            cache_creation_input,
        } => {
            let cache_read = cache_read_input.unwrap_or(0);
            let cache_create = cache_creation_input.unwrap_or(0);
            guard.session_input_tokens = guard.session_input_tokens.saturating_add(input);
            guard.session_output_tokens = guard.session_output_tokens.saturating_add(output);
            guard.session_cache_read_tokens =
                guard.session_cache_read_tokens.saturating_add(cache_read);
            guard.session_cache_creation_tokens = guard
                .session_cache_creation_tokens
                .saturating_add(cache_create);
            guard.last_context_tokens = input
                .saturating_add(cache_read)
                .saturating_add(cache_create)
                .saturating_add(output) as usize;
            if output > guard.generation_call_reported_tokens {
                guard.generation_output_tokens = guard
                    .generation_output_tokens
                    .saturating_add(output - guard.generation_call_reported_tokens);
                guard.generation_call_reported_tokens = output;
                guard.generation_rate_estimated = false;
                guard.refresh_generation_rate();
            }
            if guard.generation_output_tokens == 0
                && let Some(started) = guard.api_call_started_at.or(guard.turn_started_at)
            {
                let rate = compute_tokens_per_sec(output, started.elapsed());
                if rate > 0.0 {
                    guard.tokens_per_sec = rate;
                }
            }
            guard.api_call_started_at = Some(Instant::now());
            None
        }
        ServerEvent::RetryRollback { attempt, max } => {
            guard.pause_generation_rate();
            guard.generation_call_reported_tokens = 0;
            guard.clear_reply_state();
            guard.error = None;
            guard.live_thinking = LiveThinking::default();
            guard.live_tools.clear();
            guard.api_call_started_at = Some(Instant::now());
            let detail = format!("Retrying attempt {attempt}/{max}…");
            guard.live_status_detail = Some(detail.clone());
            guard.detail = detail;
            None
        }
        ServerEvent::KvCacheRequest { .. } => {
            guard.begin_generation_call();
            None
        }
        event @ (ServerEvent::Done { .. } | ServerEvent::Interrupted) => {
            guard.pause_generation_rate();
            // Terminal turn events must reach `run_owned_chat` so it settles
            // the turn (`finish_response` / `finish_turn`). Swallowing them
            // here left `busy` (and the desktop Working timer) stuck forever
            // after both normal completion and Stop.
            Some(event)
        }
        ServerEvent::ConnectionPhase { phase } => {
            let trimmed = phase.trim();
            if !trimmed.is_empty()
                && (trimmed.to_ascii_lowercase().contains("retry")
                    || (guard.reply.is_empty() && guard.live_tools.is_empty()))
            {
                guard.api_call_started_at = Some(Instant::now());
                guard.generation_rate_estimated = false;
                guard.refresh_generation_rate();
            }
            None
        }
        ServerEvent::StatusDetail { detail } => {
            let clean = display_text(&detail, 240);
            if !clean.trim().is_empty() {
                guard.live_status_detail = Some(clean.clone());
                guard.detail = clean;
            }
            None
        }
        ServerEvent::SessionBookmark {
            session_id, saved, ..
        } => {
            // Another attached client bookmarking/unbookmarking this session
            // previously fell through and was dropped, so the GUI kept
            // showing the stale saved state until a restart.
            if guard.session_id.as_deref() == Some(session_id.as_str()) {
                guard.saved = saved;
            }
            None
        }
        ServerEvent::SessionRenamed {
            session_id,
            title,
            display_title,
        } => {
            let matched = guard.session_id.as_deref() == Some(session_id.as_str());
            if matched {
                guard.title = Some(display_title.clone());
                crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache();
            }
            drop(guard);
            if matched {
                db::sync_session_renamed(&session_id, &display_title, title.as_deref());
            }
            None
        }
        ServerEvent::SoftInterruptInjected { content, .. } => {
            // A queued steering message reached the model. Retire it from
            // the pending list (oldest match first — the server injects in
            // queue order) and keep it with the turn so the next prompt
            // rotation can fold it into the transcript in order.
            if let Some(position) = guard
                .queued_steers
                .iter()
                .position(|queued| queued == &content)
            {
                guard.queued_steers.remove(position);
            }
            guard.injected_steers.push(content);
            guard.notify_live_change();
            None
        }
        other => Some(other),
    }
}

/// Send a steering message into the session's soft-interrupt queue and
/// record it locally so the UI can show it as queued until the server
/// reports the injection. Mirrors the CLI's interleave send: the message
/// is delivered at the turn's next safe point, never by cancelling.
pub(super) async fn queue_steer_for_turn(
    client: &mut BridgeSocketClient,
    state: &Arc<Mutex<OwnedChat>>,
    content: String,
    images: Vec<(String, String)>,
) -> Result<Value, String> {
    client
        .soft_interrupt(content.clone(), images)
        .await
        .map_err(|error| format!("{error:#}"))?;
    let mut owned = state.lock().unwrap_or_else(|error| error.into_inner());
    owned.queued_steers.push(content);
    owned.notify_live_change();
    Ok(json!({"ok": true, "queued": true, "queued_steers": owned.queued_steers.clone()}))
}

/// Drop every steering message still waiting in the server queue.
pub(super) async fn clear_steers_for_turn(
    client: &mut BridgeSocketClient,
    state: &Arc<Mutex<OwnedChat>>,
) -> Result<Value, String> {
    client
        .cancel_soft_interrupts()
        .await
        .map_err(|error| format!("{error:#}"))?;
    let mut owned = state.lock().unwrap_or_else(|error| error.into_inner());
    owned.queued_steers.clear();
    owned.notify_live_change();
    Ok(json!({"ok": true, "queued_steers": owned.queued_steers.clone()}))
}

pub(super) fn rebuild_transcript_from_history(
    messages: &[crate::protocol::HistoryMessage],
) -> String {
    let mut transcript = String::new();
    let count = messages.len();
    for message in messages.iter().skip(count.saturating_sub(40)) {
        let role = match message.role.as_str() {
            "user" => "You",
            "assistant" => "AlphaCode",
            _ => "Session",
        };
        let body = display_text(&message.content, 4000);
        if !body.trim().is_empty() {
            append_reply(&mut transcript, &format!("{role}\n{body}\n\n"));
        }
    }
    transcript
}

/// Shared scaffolding for the idle-control arms of [`handle_idle_control`]:
/// run `wait` under `timeout`, then deliver the outcome on `reply` — the
/// value on success, the formatted error on failure, or `timeout_message`
/// when the wait does not finish in time.
pub(super) async fn await_control_reply<T, F>(
    reply: oneshot::Sender<Result<T, String>>,
    timeout: Duration,
    timeout_message: &str,
    wait: F,
) where
    F: std::future::Future<Output = Result<T>>,
{
    match tokio::time::timeout(timeout, wait).await {
        Ok(Ok(val)) => {
            let _ = reply.send(Ok(val));
        }
        Ok(Err(err)) => {
            let _ = reply.send(Err(format!("{err:#}")));
        }
        Err(_) => {
            let _ = reply.send(Err(timeout_message.to_string()));
        }
    }
}

pub(super) async fn handle_idle_control(
    client: &mut BridgeSocketClient,
    state: &Arc<Mutex<OwnedChat>>,
    control: OwnedControl,
) -> Result<()> {
    match control {
        OwnedControl::Ready(reply) => {
            let _ = reply.send(Ok(json!({"ready": true})));
        }
        OwnedControl::Clear(reply) => {
            let id = client.alloc_id();
            if let Err(err) = client.send_request(&Request::Clear { id }).await {
                let _ = reply.send(Err(format!("{err:#}")));
                return Err(err);
            }
            await_control_reply(reply, Duration::from_secs(10), "Clear timed out", async {
                loop {
                    match client.read_event().await? {
                        ServerEvent::SessionId { session_id } => {
                            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
                            s.session_id = Some(session_id.clone());
                            s.title = None;
                            s.saved = false;
                            s.client_prompt_id = None;
                            s.reply.clear();
                            s.transcript.clear();
                            s.queued_steers.clear();
                            s.injected_steers.clear();
                            s.live_thinking = LiveThinking::default();
                            s.live_tools.clear();
                            s.side_pane_images.clear();
                            s.generated_images.clear();
                            s.last_context_tokens = 0;
                            s.session_input_tokens = 0;
                            s.session_output_tokens = 0;
                            s.session_cache_read_tokens = 0;
                            s.session_cache_creation_tokens = 0;
                            s.tokens_per_sec = 0.0;
                            s.error = None;
                            s.detail = "Conversation cleared.".to_string();
                            return Ok::<_, anyhow::Error>(
                                json!({"cleared": true, "session_id": session_id}),
                            );
                        }
                        ServerEvent::Error {
                            id: eid, message, ..
                        } if eid == id => bail!(message),
                        other => {
                            let _ = apply_owned_server_event(state, other);
                        }
                    }
                }
            })
            .await;
        }
        OwnedControl::Compact(reply) => {
            let id = client.alloc_id();
            if let Err(err) = client.send_request(&Request::Compact { id }).await {
                let _ = reply.send(Err(format!("{err:#}")));
                return Err(err);
            }
            await_control_reply(
                reply,
                Duration::from_secs(15),
                "Compaction request timed out",
                async {
                    loop {
                        match client.read_event().await? {
                            ServerEvent::CompactResult {
                                id: cid,
                                message,
                                success,
                            } if cid == id => {
                                return Ok::<_, anyhow::Error>(
                                    json!({"success": success, "message": message}),
                                );
                            }
                            ServerEvent::Error {
                                id: eid, message, ..
                            } if eid == id => bail!(message),
                            other => {
                                let _ = apply_owned_server_event(state, other);
                            }
                        }
                    }
                },
            )
            .await;
        }
        OwnedControl::Rewind {
            message_index,
            reply,
        } => {
            let id = client.alloc_id();
            if let Err(err) = client
                .send_request(&Request::Rewind { id, message_index })
                .await
            {
                let _ = reply.send(Err(format!("{err:#}")));
                return Err(err);
            }
            await_control_reply(reply, Duration::from_secs(10), "Rewind timed out", async {
                loop {
                    match client.read_event().await? {
                        ServerEvent::History { id: hid, messages, .. } if hid == id => {
                            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
                            s.reply.clear();
                            s.live_thinking = LiveThinking::default();
                            s.live_tools.clear();
                            s.generated_images.clear();
                            s.side_pane_images.clear();
                            s.transcript = rebuild_transcript_from_history(&messages);
                            s.detail = format!("Rewound to message {message_index}");
                            return Ok::<_, anyhow::Error>(json!({"rewound": true, "message_index": message_index, "message_count": messages.len()}));
                        }
                        ServerEvent::Error { id: eid, message, .. } if eid == id => bail!(message),
                        other => {
                            let _ = apply_owned_server_event(state, other);
                        }
                    }
                }
            })
            .await;
        }
        OwnedControl::RewindUndo(reply) => {
            let id = client.alloc_id();
            if let Err(err) = client.send_request(&Request::RewindUndo { id }).await {
                let _ = reply.send(Err(format!("{err:#}")));
                return Err(err);
            }
            await_control_reply(
                reply,
                Duration::from_secs(10),
                "Rewind undo timed out",
                async {
                    loop {
                        match client.read_event().await? {
                            ServerEvent::History {
                                id: hid, messages, ..
                            } if hid == id => {
                                let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
                                s.reply.clear();
                                s.live_thinking = LiveThinking::default();
                                s.live_tools.clear();
                                s.generated_images.clear();
                                s.side_pane_images.clear();
                                s.transcript = rebuild_transcript_from_history(&messages);
                                s.detail = "Restored rewound messages".to_string();
                                return Ok::<_, anyhow::Error>(
                                    json!({"undone": true, "message_count": messages.len()}),
                                );
                            }
                            ServerEvent::Error {
                                id: eid, message, ..
                            } if eid == id => bail!(message),
                            other => {
                                let _ = apply_owned_server_event(state, other);
                            }
                        }
                    }
                },
            )
            .await;
        }
        OwnedControl::Split(reply) => {
            let id = client.alloc_id();
            if let Err(err) = client.send_request(&Request::Split { id }).await {
                let _ = reply.send(Err(format!("{err:#}")));
                return Err(err);
            }
            await_control_reply(reply, Duration::from_secs(10), "Fork timed out", async {
                loop {
                    match client.read_event().await? {
                        ServerEvent::SplitResponse {
                            id: sid,
                            new_session_id,
                            new_session_name,
                        } if sid == id => {
                            return Ok::<_, anyhow::Error>(json!({
                                "forked": true,
                                "new_session_id": new_session_id,
                                "new_session_name": new_session_name,
                            }));
                        }
                        ServerEvent::Error {
                            id: eid, message, ..
                        } if eid == id => bail!(message),
                        other => {
                            let _ = apply_owned_server_event(state, other);
                        }
                    }
                }
            })
            .await;
        }
        OwnedControl::Transfer(reply) => {
            let id = client.alloc_id();
            if let Err(err) = client.send_request(&Request::Transfer { id }).await {
                let _ = reply.send(Err(format!("{err:#}")));
                return Err(err);
            }
            await_control_reply(
                reply,
                Duration::from_secs(15),
                "Transfer timed out",
                async {
                    loop {
                        match client.read_event().await? {
                            ServerEvent::Ack { id: aid } if aid == id => {}
                            ServerEvent::SessionId { session_id } => {
                                return Ok::<_, anyhow::Error>(
                                    json!({"transferred": true, "session_id": session_id}),
                                );
                            }
                            ServerEvent::Done { id: did } if did == id => {
                                return Ok::<_, anyhow::Error>(json!({"transferred": true}));
                            }
                            ServerEvent::Error {
                                id: eid, message, ..
                            } if eid == id => bail!(message),
                            other => {
                                let _ = apply_owned_server_event(state, other);
                            }
                        }
                    }
                },
            )
            .await;
        }
        OwnedControl::GetSessionTranscript { session_id, reply } => {
            let id = client.alloc_id();
            if let Err(err) = client
                .send_request(&Request::GetSessionTranscript { id, session_id })
                .await
            {
                let _ = reply.send(Err(format!("{err:#}")));
                return Err(err);
            }
            await_control_reply(
                reply,
                Duration::from_secs(5),
                "Transcript export timed out",
                async {
                    loop {
                        match client.read_event().await? {
                            ServerEvent::SessionTranscript { id: tid, text, .. } if tid == id => {
                                return Ok::<_, anyhow::Error>(text);
                            }
                            ServerEvent::Error {
                                id: eid, message, ..
                            } if eid == id => bail!(message),
                            other => {
                                let _ = apply_owned_server_event(state, other);
                            }
                        }
                    }
                },
            )
            .await;
        }
        OwnedControl::SwitchAccount {
            provider,
            label,
            reply,
        } => {
            let id = client.alloc_id();
            let req = if provider == "claude" {
                Request::SwitchAnthropicAccount { id, label }
            } else {
                Request::SwitchOpenAiAccount { id, label }
            };
            if let Err(err) = client.send_request(&req).await {
                let _ = reply.send(Err(format!("{err:#}")));
                return Err(err);
            }
            let _ = reply.send(Ok(()));
        }
        OwnedControl::SetServiceTier { tier, reply } => {
            let id = client.alloc_id();
            if let Err(err) = client
                .send_request(&Request::SetServiceTier {
                    id,
                    service_tier: tier,
                })
                .await
            {
                let _ = reply.send(Err(format!("{err:#}")));
                return Err(err);
            }
            await_control_reply(
                reply,
                Duration::from_secs(4),
                "SetServiceTier timed out",
                async {
                    loop {
                        match client.read_event().await? {
                            ServerEvent::ServiceTierChanged {
                                id: sid,
                                service_tier,
                                error,
                            } if sid == id => {
                                if let Some(err) = error {
                                    bail!(err);
                                }
                                return Ok::<_, anyhow::Error>(service_tier);
                            }
                            ServerEvent::Error {
                                id: eid, message, ..
                            } if eid == id => bail!(message),
                            other => {
                                let _ = apply_owned_server_event(state, other);
                            }
                        }
                    }
                },
            )
            .await;
        }
        OwnedControl::SetTransport { transport, reply } => {
            let id = client.alloc_id();
            if let Err(err) = client
                .send_request(&Request::SetTransport { id, transport })
                .await
            {
                let _ = reply.send(Err(format!("{err:#}")));
                return Err(err);
            }
            await_control_reply(
                reply,
                Duration::from_secs(4),
                "SetTransport timed out",
                async {
                    loop {
                        match client.read_event().await? {
                            ServerEvent::TransportChanged {
                                id: tid,
                                transport,
                                error,
                            } if tid == id => {
                                if let Some(err) = error {
                                    bail!(err);
                                }
                                return Ok::<_, anyhow::Error>(transport);
                            }
                            ServerEvent::Error {
                                id: eid, message, ..
                            } if eid == id => bail!(message),
                            other => {
                                let _ = apply_owned_server_event(state, other);
                            }
                        }
                    }
                },
            )
            .await;
        }
        OwnedControl::QueueSteer {
            content,
            images,
            reply,
        } => {
            // Between turns the server still accepts the queue — it holds
            // the message for the next turn, exactly like the CLI's
            // stranded-queue recovery.
            let result = queue_steer_for_turn(client, state, content, images).await;
            let _ = reply.send(result);
        }
        OwnedControl::ClearSteers { reply } => {
            let result = clear_steers_for_turn(client, state).await;
            let _ = reply.send(result);
        }
        OwnedControl::SetDispatchPolicy {
            mode,
            allowed_tools,
            one_shot,
            clear,
            reply,
        } => {
            let id = client.alloc_id();
            if let Err(err) = client
                .send_request(&Request::SetDispatchPolicy {
                    id,
                    mode,
                    allowed_tools,
                    one_shot,
                    clear,
                })
                .await
            {
                let _ = reply.send(Err(format!("{err:#}")));
                return Err(err);
            }
            await_control_reply(
                reply,
                Duration::from_secs(4),
                "SetDispatchPolicy timed out",
                async {
                    loop {
                        match client.read_event().await? {
                            ServerEvent::Done { id: done_id } if done_id == id => {
                                return Ok::<_, anyhow::Error>(
                                    json!({"dispatch_policy_applied": true}),
                                );
                            }
                            ServerEvent::Error {
                                id: eid, message, ..
                            } if eid == id => bail!(message),
                            other => {
                                let _ = apply_owned_server_event(state, other);
                            }
                        }
                    }
                },
            )
            .await;
        }
    }
    Ok(())
}

pub(super) async fn run_owned_chat(
    state: Arc<Mutex<OwnedChat>>,
    mut prompts: mpsc::Receiver<DesktopInput>,
    mut command_answers: mpsc::Receiver<DesktopCommandAnswer>,
    mut cancels: mpsc::Receiver<()>,
    mut controls: mpsc::Receiver<OwnedControl>,
    client: Option<BridgeSocketClient>,
) -> Result<()> {
    let mut client = if let Some(client) = client {
        client
    } else {
        let (working_dir, resume) = {
            let state = state.lock().unwrap_or_else(|error| error.into_inner());
            (state.working_dir.clone(), state.session_id.clone())
        };
        let (client, session_id) = connect_owned_chat(working_dir, resume).await?;
        let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
        state.session_id = Some(session_id);
        state.error = None;
        if !state.busy {
            state.detail = "Connected. Ready for your next task.".to_string();
        }
        state.notify_live_change();
        client
    };

    loop {
        let prompt = tokio::select! {
            maybe_prompt = prompts.recv() => match maybe_prompt {
                Some(p) => p,
                None => break,
            },
            Some(answer) = command_answers.recv() => {
                let _ = answer.accepted.send(Err("The command no longer needs input".to_owned()));
                continue;
            }
            Some(control) = controls.recv() => {
                handle_idle_control(&mut client, &state, control).await?;
                continue;
            }
            event = client.read_event() => {
                if let Some(ServerEvent::SessionCloseRequested { reason }) = apply_owned_server_event(&state, event?) {
                    bail!("{reason}");
                }
                continue;
            }
        };

        let request_id = match client.send_message(&prompt.content, prompt.images).await {
            Ok(id) => id,
            Err(error) => {
                let _ = prompt
                    .accepted
                    .send(Err("Could not send the prompt to AlphaCode".to_string()));
                return Err(error);
            }
        };
        let acknowledged = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                match client.read_event().await? {
                    ServerEvent::Ack { id } if id == request_id => {
                        return Ok::<_, anyhow::Error>(Ok(()));
                    }
                    ServerEvent::Error { id, message, .. } if id == request_id => {
                        return Ok(Err(message));
                    }
                    other => {
                        let _ = apply_owned_server_event(&state, other);
                    }
                }
            }
        })
        .await;
        match acknowledged {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(message))) => {
                let _ = prompt.accepted.send(Err(message));
                continue;
            }
            _ => {
                let _ = prompt.accepted.send(Err(
                    "Delivery could not be confirmed. Check the chat before retrying.".to_string(),
                ));
                bail!("AlphaCode did not acknowledge the prompt");
            }
        }
        {
            let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
            if !std::mem::take(&mut state.prompt_pre_recorded) {
                let previous = std::mem::take(&mut state.reply);
                if !previous.is_empty() {
                    append_reply(&mut state.transcript, &previous);
                    append_reply(&mut state.transcript, "\n\n");
                }
                append_reply(
                    &mut state.transcript,
                    &format!("You\n{}\n\nAlphaCode\n", prompt.content),
                );
                state.turn_seq = state.turn_seq.saturating_add(1);
                state.live_thinking = LiveThinking::default();
                state.live_tools.clear();
                state.side_pane_images.clear();
                state.generated_images.clear();
            }
            state.error = None;
            state.mark_turn_started();
            state.api_call_started_at = Some(Instant::now());
        }
        {
            if !crate::alphacode_app_core::server::auto_title::is_greeting_or_command_for_auto_title(
                &prompt.content,
            ) && let Some(smart_title) = session_index::smart_title_from_text(&prompt.content)
            {
                let mut guard = state.lock().unwrap_or_else(|error| error.into_inner());
                let is_default = guard.title.as_deref().is_none_or(|t| {
                    let tr = t.trim();
                    tr.is_empty()
                        || tr.eq_ignore_ascii_case("New Conversation")
                        || tr.eq_ignore_ascii_case("AlphaCode chat")
                        || tr.eq_ignore_ascii_case("AlphaCode Companion")
                        || tr.eq_ignore_ascii_case("New Chat")
                });
                if is_default {
                    // Use the prompt snippet as an immediate in-memory label while
                    // the turn streams; the server emits `SessionRenamed` with the
                    // AI-generated title once the turn finishes.
                    guard.title = Some(smart_title);
                }
            }
        }
        let _ = prompt.accepted.send(Ok(()));
        let mut command_request_id: Option<String> = None;
        loop {
            let event = tokio::select! {
                event = client.read_event() => event?,
                Some(()) = cancels.recv() => {
                    {
                        let mut owned = state.lock().unwrap_or_else(|error| error.into_inner());
                        if command_request_id.take().is_some() {
                            owned.input_request = None;
                        }
                        owned.detail = "Cancelling the current turn…".to_string();
                        owned.live_status_detail = Some(owned.detail.clone());
                        owned.notify_live_change();
                    }
                    client.cancel().await?;
                    continue;
                }
                Some(answer) = command_answers.recv() => {
                    if command_request_id.as_deref() != Some(answer.request_id.as_str()) {
                        let _ = answer.accepted.send(Err("The command no longer needs input".to_owned()));
                        continue;
                    }
                    command_request_id = None;
                    if let Err(error) = client.send_stdin_response(&answer.request_id, &answer.content).await {
                        let _ = answer.accepted.send(Err("Could not deliver command input".to_owned()));
                        return Err(error);
                    }
                    let _ = answer.accepted.send(Ok(()));
                    let mut owned = state.lock().unwrap_or_else(|error| error.into_inner());
                    owned.input_request = None;
                    owned.detail = "Continuing the command…".to_owned();
                    owned.notify_live_change();
                    continue;
                }
                Some(control) = controls.recv() => {
                    match control {
                        OwnedControl::QueueSteer { content, images, reply } => {
                            // Steering is the one control that exists *for*
                            // the busy state: queue it into the running turn
                            // instead of rejecting it like the others.
                            let result = queue_steer_for_turn(&mut client, &state, content, images).await;
                            let _ = reply.send(result);
                        }
                        OwnedControl::ClearSteers { reply } => {
                            let result = clear_steers_for_turn(&mut client, &state).await;
                            let _ = reply.send(result);
                        }
                        OwnedControl::Ready(r)
                        | OwnedControl::Clear(r)
                        | OwnedControl::Compact(r)
                        | OwnedControl::Rewind { reply: r, .. }
                        | OwnedControl::RewindUndo(r)
                        | OwnedControl::Split(r)
                        | OwnedControl::Transfer(r) => {
                            let _ = r.send(Err("Session is busy; wait for the turn to finish".to_string()));
                        }
                        OwnedControl::GetSessionTranscript { reply, .. } => {
                            let _ = reply.send(Err("Session is busy; wait for the turn to finish".to_string()));
                        }
                        OwnedControl::SwitchAccount { reply, .. } => {
                            let _ = reply.send(Err("Session is busy; wait for the turn to finish".to_string()));
                        }
                        OwnedControl::SetServiceTier { reply, .. }
                        | OwnedControl::SetTransport { reply, .. } => {
                            let _ = reply.send(Err("Session is busy; wait for the turn to finish".to_string()));
                        }
                        OwnedControl::SetDispatchPolicy {
                            mode,
                            allowed_tools,
                            one_shot,
                            clear,
                            reply,
                        } => {
                            // A mode change mid-turn is legitimate: it
                            // gates subsequent tool calls. Fire and
                            // report send success; the daemon acks on
                            // the event stream the busy loop owns.
                            let id = client.alloc_id();
                            let result = client
                                .send_request(&Request::SetDispatchPolicy {
                                    id,
                                    mode,
                                    allowed_tools,
                                    one_shot,
                                    clear,
                                })
                                .await
                                .map(|()| json!({"dispatch_policy_applied": true}))
                                .map_err(|err| format!("{err:#}"));
                            let _ = reply.send(result);
                        }
                    }
                    continue;
                }
            };
            if let ServerEvent::StdinRequest {
                request_id,
                prompt,
                is_password,
                ..
            } = event
            {
                command_request_id = Some(request_id.clone());
                let mut owned = state.lock().unwrap_or_else(|error| error.into_inner());
                owned.detail = display_text(&prompt, 240);
                owned.input_request = Some(CommandInput {
                    request_id,
                    prompt: display_text(&prompt, 240),
                    is_password,
                });
                owned.notify_live_change();
                continue;
            }
            if let Some(remaining) = apply_owned_server_event(&state, event) {
                let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
                match remaining {
                    ServerEvent::Done { id } if id == request_id => {
                        state.finish_response();
                        let finished_sid = state.session_id.clone();
                        drop(state);
                        if let Some(sid) = finished_sid {
                            tokio::task::spawn_blocking(move || {
                                db::sync_session_by_id(&sid);
                            });
                        }
                        break;
                    }
                    ServerEvent::Interrupted => {
                        state.finish_turn(
                            "Interrupted",
                            Some("The response was interrupted before it finished.".into()),
                        );
                        break;
                    }
                    ServerEvent::ProviderGuardrail { message, .. } => {
                        state.finish_turn("Response blocked", Some(message));
                        break;
                    }
                    ServerEvent::Error {
                        id,
                        message,
                        retry_after_secs,
                    } => {
                        if turn_state::error_ends_turn(id, request_id) {
                            // Terminal for this turn (see `turn_terminal_event`
                            // on the server): no `Done` follows, even when the
                            // provider supplied a retry-after hint. Keeping the
                            // turn busy here spun the GUI forever on rate-limit
                            // failures; the hint is recovery detail instead.
                            state.finish_turn(
                                "Response failed",
                                Some(turn_state::turn_error_message(&message, retry_after_secs)),
                            );
                            break;
                        }
                        // Another request's error (e.g. a control request) is
                        // not this turn's outcome — the TUI leaves the active
                        // turn running for it. Surface it without ending or
                        // failing the live turn.
                        state.detail = format!("Another request failed: {message}");
                        state.notify_live_change();
                    }
                    ServerEvent::SessionCloseRequested { reason } => bail!("{reason}"),
                    _ => {}
                }
            }
        }
    }
    Ok(())
}
