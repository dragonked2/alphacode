//! Claude probes.
use super::*;

// ---------------------------------------------------------------------------
// Native Claude (Anthropic Messages API) probes
// ---------------------------------------------------------------------------
//
// Unlike the OpenAI-compatible probes above, these drive the production
// `AnthropicProvider` runtime directly. That runtime resolves OAuth/API-key
// credentials, runs the Claude Code OAuth preflight, shapes the Messages-API
// request (system identity, thinking config, tool-name remapping), and
// translates the SSE stream into `StreamEvent`s. Exercising it here means
// `provider-doctor claude` validates the real subscription path instead of a
// parallel HTTP re-implementation that could silently drift.

/// A small wrapper so the doctor can build a provider once and reuse it across
/// the chat/stream/tool stages (each stage opens its own request).
pub(super) fn build_native_claude_provider(model: &str) -> anyhow::Result<AnthropicProvider> {
    let provider = AnthropicProvider::new();
    provider
        .set_model(model)
        .with_context(|| format!("select Claude model `{model}` for native probe"))?;
    Ok(provider)
}

/// Convert the provider's streamed token-usage event into the OpenAI-style
/// `usage` evidence object the ledger/spend accounting already understands
/// (`input_tokens`/`output_tokens`, mirrored into `prompt_tokens`/
/// `completion_tokens`).
pub(super) fn usage_evidence(
    input_tokens: u64,
    output_tokens: u64,
    cache_read: u64,
    cache_creation: u64,
) -> serde_json::Value {
    serde_json::json!({
        "input_tokens": input_tokens,
        "output_tokens": output_tokens,
        "prompt_tokens": input_tokens,
        "completion_tokens": output_tokens,
        "total_tokens": input_tokens + output_tokens,
        "cache_read_input_tokens": cache_read,
        "cache_creation_input_tokens": cache_creation,
    })
}

/// Outcome of consuming a native Claude stream for a single probe.
#[derive(Default)]
pub(super) struct NativeClaudeStreamOutcome {
    pub(super) text: String,
    pub(super) chunk_count: usize,
    /// Number of thinking deltas seen (extended/adaptive thinking). Useful when
    /// a turn is consumed entirely by reasoning and emits no visible text.
    pub(super) thinking_chunk_count: usize,
    /// Length of streamed reasoning text (sum of `ThinkingDelta` payloads).
    /// Distinct from `thinking_chunk_count`: a provider can emit a single empty
    /// `ThinkingStart`/`ThinkingEnd` pair without ever streaming visible
    /// reasoning text, which we must classify as `opaque`/`none`, not `streamed`.
    pub(super) reasoning_text_len: usize,
    /// Saw an *opaque* reasoning signal: a `thought_signature` (Gemini-3), a
    /// `ThinkingSignatureDelta`, or an `OpenAIReasoning` item. This is the
    /// evidence that the model reasoned even though it never streamed the text.
    pub(super) saw_reasoning_signal: bool,
    /// Total stream events observed, for diagnosing empty/odd streams.
    pub(super) total_events: usize,
    pub(super) saw_message_end: bool,
    pub(super) stop_reason: Option<String>,
    pub(super) tool_calls: Vec<NativeClaudeToolCall>,
    pub(super) input_tokens: u64,
    pub(super) output_tokens: u64,
    pub(super) cache_read: u64,
    pub(super) cache_creation: u64,
}

#[derive(Clone)]
pub(super) struct NativeClaudeToolCall {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) input_json: String,
    /// Gemini 3 "thought signature" replayed back on the matching `functionCall`
    /// part in later turns. The Antigravity/Cloud Code backend rejects a
    /// follow-up turn whose tool_use omits it. `None` for providers (e.g.
    /// Claude) that do not emit thought signatures.
    pub(super) thought_signature: Option<String>,
}

impl NativeClaudeStreamOutcome {
    pub(super) fn usage_evidence(&self) -> Option<serde_json::Value> {
        if self.input_tokens == 0 && self.output_tokens == 0 {
            return None;
        }
        Some(usage_evidence(
            self.input_tokens,
            self.output_tokens,
            self.cache_read,
            self.cache_creation,
        ))
    }

    /// Compact, secret-free description of what the stream produced, for failure
    /// messages (`stop_reason`, event/text/thinking counts).
    pub(super) fn diagnostics(&self) -> String {
        format!(
            "stop_reason={:?}, events={}, text_deltas={}, thinking_deltas={}, tool_calls={}",
            self.stop_reason,
            self.total_events,
            self.chunk_count,
            self.thinking_chunk_count,
            self.tool_calls.len()
        )
    }

    /// Did any captured tool call carry a Gemini-3 `thought_signature`? This is
    /// an opaque reasoning signal even when the model streamed no reasoning text.
    fn any_tool_signature(&self) -> bool {
        self.tool_calls
            .iter()
            .any(|call| call.thought_signature.is_some())
    }

    /// Classify how this turn exposed the model's reasoning:
    /// - `streamed`: streamed visible reasoning text (`ThinkingDelta`).
    /// - `opaque`: no reasoning text, but an opaque reasoning signal was present
    ///   (a `thought_signature`, a `ThinkingSignatureDelta`, or an
    ///   `OpenAIReasoning` item). Legitimate and common (Gemini-3, OpenAI).
    /// - `none`: neither was observed.
    ///
    /// All three are valid; the reasoning checkpoint records the classification
    /// and never fails on `none`.
    pub(super) fn reasoning_capability(&self) -> &'static str {
        if self.reasoning_text_len > 0 {
            "streamed"
        } else if self.saw_reasoning_signal || self.any_tool_signature() {
            "opaque"
        } else {
            "none"
        }
    }
}

/// Drive any native [`Provider`] runtime's `complete` and fold the resulting
/// stream into a single outcome, surfacing any provider-emitted error as a hard
/// failure.
///
/// Shared by the native Claude and native Antigravity probes: both drive the
/// production provider runtime (auth, request shaping, SSE/stream translation,
/// tool-name mapping) rather than re-implementing the wire protocol, so the
/// doctor exercises the exact code path a real session uses.
pub(super) async fn consume_native_stream(
    provider: &dyn Provider,
    messages: &[Message],
    tools: &[ToolDefinition],
    system: &str,
    timeout: std::time::Duration,
) -> anyhow::Result<NativeClaudeStreamOutcome> {
    use futures::StreamExt;

    let mut stream = provider
        .complete(messages, tools, system, None)
        .await
        .context("open native provider stream")?;

    tokio::time::timeout(timeout, async move {
        let mut outcome = NativeClaudeStreamOutcome::default();
        let mut pending_tool: Option<NativeClaudeToolCall> = None;
        while let Some(event) = stream.next().await {
            outcome.total_events += 1;
            match event.context("native provider stream event error")? {
                StreamEvent::TextDelta(text) => {
                    outcome.chunk_count += 1;
                    outcome.text.push_str(&text);
                }
                StreamEvent::ThinkingDelta(text) => {
                    outcome.thinking_chunk_count += 1;
                    outcome.reasoning_text_len += text.len();
                }
                // Opaque reasoning signals: the model reasoned but the runtime
                // surfaces only a signature/encrypted item, not readable text.
                StreamEvent::ThinkingSignatureDelta(signature) => {
                    if !signature.is_empty() {
                        outcome.saw_reasoning_signal = true;
                    }
                }
                StreamEvent::OpenAIReasoning { .. } => {
                    outcome.saw_reasoning_signal = true;
                }
                StreamEvent::ToolUseStart { id, name } => {
                    pending_tool = Some(NativeClaudeToolCall {
                        id,
                        name,
                        input_json: String::new(),
                        thought_signature: None,
                    });
                }
                StreamEvent::ToolInputDelta(fragment) => {
                    if let Some(tool) = pending_tool.as_mut() {
                        tool.input_json.push_str(&fragment);
                    }
                }
                StreamEvent::ToolUseEnd => {
                    if let Some(tool) = pending_tool.take() {
                        outcome.tool_calls.push(tool);
                    }
                }
                // Emitted after the matching `ToolUseEnd`; attach it to the most
                // recent tool call so probes can replay it on the next turn.
                StreamEvent::ToolUseSignature(signature) => {
                    if let Some(tool) = outcome.tool_calls.last_mut()
                        && !signature.is_empty()
                    {
                        tool.thought_signature = Some(signature);
                    }
                }
                StreamEvent::TokenUsage {
                    input_tokens,
                    output_tokens,
                    cache_read_input_tokens,
                    cache_creation_input_tokens,
                } => {
                    if let Some(value) = input_tokens {
                        outcome.input_tokens = value;
                    }
                    if let Some(value) = output_tokens {
                        outcome.output_tokens = value;
                    }
                    if let Some(value) = cache_read_input_tokens {
                        outcome.cache_read = value;
                    }
                    if let Some(value) = cache_creation_input_tokens {
                        outcome.cache_creation = value;
                    }
                }
                StreamEvent::MessageEnd { stop_reason } => {
                    outcome.saw_message_end = true;
                    outcome.stop_reason = stop_reason;
                    // Do NOT break here: the Anthropic runtime emits the final
                    // `TokenUsage` event *after* `MessageEnd`, so we keep draining
                    // until the stream ends to capture token accounting for spend.
                }
                StreamEvent::Error { message, .. } => {
                    return Err(anyhow!(message));
                }
                _ => {}
            }
        }
        Ok(outcome)
    })
    .await
    .context("native provider stream timed out")?
}

/// Stage: non-streaming chat completion.
///
/// The native runtime always streams, so "non-streaming" here means "a single
/// turn that produces a coherent final answer". We assert the model returned
/// text and reached a clean end-of-message.
pub async fn run_live_claude_native_smoke(
    model: &str,
) -> anyhow::Result<crate::live_tests::LiveVerificationStage> {
    let started = std::time::Instant::now();
    let provider = build_native_claude_provider(model)?;
    let messages = vec![Message {
        role: Role::User,
        content: vec![ContentBlock::Text {
            text: "Reply with exactly AUTH_TEST_OK and nothing else.".to_string(),
            cache_control: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    }];
    let system = "You are a live provider smoke test. Answer with the exact requested token only.";
    let outcome = consume_native_stream(
        &provider,
        &messages,
        &[],
        system,
        std::time::Duration::from_secs(60),
    )
    .await?;

    ensure!(
        outcome.saw_message_end,
        "native Claude smoke ended without a message_end event ({})",
        outcome.diagnostics()
    );
    ensure!(
        outcome.text.contains("AUTH_TEST_OK"),
        "native Claude smoke returned unexpected content: {:?} ({})",
        crate::alphacode_base::util::truncate_str(outcome.text.trim(), 200),
        outcome.diagnostics()
    );

    let mut stage = crate::live_tests::LiveVerificationStage::passed(
        crate::live_tests::checkpoints::NON_STREAMING_CHAT_COMPLETION,
    )
    .with_duration_ms(started.elapsed().as_millis() as u64)
    .with_evidence("model", serde_json::json!(model))
    .with_evidence("matched_expected_content", serde_json::json!(true))
    .with_evidence(
        "stop_reason",
        serde_json::json!(outcome.stop_reason.clone()),
    );
    if let Some(usage) = outcome.usage_evidence() {
        stage = stage.with_evidence("usage", usage);
    }
    Ok(stage)
}

/// Stage: streaming chat completion.
///
/// Asserts the runtime delivered the answer incrementally (multiple text
/// deltas) rather than as a single blob, which is the property the streaming
/// checkpoint exists to guard.
pub async fn run_live_claude_native_stream_smoke(
    model: &str,
) -> anyhow::Result<crate::live_tests::LiveVerificationStage> {
    let started = std::time::Instant::now();
    let provider = build_native_claude_provider(model)?;
    let messages = vec![Message {
        role: Role::User,
        content: vec![ContentBlock::Text {
            text: "Without using any tools, write the numbers 1 through 5, each on its own \
                   line, then write STREAM_TEST_OK on the final line. Respond with plain text \
                   only and do not call any tool."
                .to_string(),
            cache_control: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    }];
    let system = "You are a live provider streaming smoke test. Follow the instructions exactly \
                  and never call a tool; reply with plain streamed text only.";

    // The OAuth runtime always injects the Claude Code tool set, so a task-like
    // prompt can occasionally make the model emit a `tool_use` turn (0 text
    // deltas) instead of streamed text. The prompt forbids tools, but the model
    // is non-deterministic, so retry a few times before declaring failure.
    const MAX_ATTEMPTS: usize = 3;
    let mut outcome = NativeClaudeStreamOutcome::default();
    let mut attempts = 0usize;
    let mut last_err: Option<String> = None;
    while attempts < MAX_ATTEMPTS {
        attempts += 1;
        let candidate = consume_native_stream(
            &provider,
            &messages,
            &[],
            system,
            std::time::Duration::from_secs(90),
        )
        .await?;

        let ok = candidate.saw_message_end
            && candidate.chunk_count > 0
            && candidate.text.contains("STREAM_TEST_OK");
        outcome = candidate;
        if ok {
            break;
        }
        last_err = Some(format!(
            "attempt {attempts}/{MAX_ATTEMPTS}: {}",
            outcome.diagnostics()
        ));
    }

    ensure!(
        outcome.saw_message_end,
        "native Claude stream smoke ended without a message_end event ({})",
        outcome.diagnostics()
    );
    ensure!(
        outcome.chunk_count > 0,
        "native Claude stream smoke produced no streamed text deltas after {attempts} attempt(s) ({}); last: {}",
        outcome.diagnostics(),
        last_err.as_deref().unwrap_or("n/a")
    );
    ensure!(
        outcome.text.contains("STREAM_TEST_OK"),
        "native Claude stream smoke returned unexpected content: {:?} ({})",
        crate::alphacode_base::util::truncate_str(outcome.text.trim(), 200),
        outcome.diagnostics()
    );

    let mut stage = crate::live_tests::LiveVerificationStage::passed(
        crate::live_tests::checkpoints::STREAMING_CHAT_COMPLETION,
    )
    .with_duration_ms(started.elapsed().as_millis() as u64)
    .with_evidence("model", serde_json::json!(model))
    .with_evidence("chunk_count", serde_json::json!(outcome.chunk_count))
    .with_evidence("attempts", serde_json::json!(attempts))
    .with_evidence(
        "thinking_chunk_count",
        serde_json::json!(outcome.thinking_chunk_count),
    )
    .with_evidence("total_events", serde_json::json!(outcome.total_events))
    .with_evidence("matched_expected_content", serde_json::json!(true))
    .with_evidence(
        "stop_reason",
        serde_json::json!(outcome.stop_reason.clone()),
    );
    if let Some(usage) = outcome.usage_evidence() {
        stage = stage.with_evidence("usage", usage);
    }
    Ok(stage)
}

/// Stage: tool-call parse + execution loop + result follow-up.
///
/// Runs a full two-turn round-trip:
///   1. Ask the model to call a tool; assert it emits a parseable `tool_use`.
///   2. Feed a synthetic `tool_result` back; assert the model consumes it and
///      produces a coherent final answer.
///
/// This single round-trip is the evidence for the `tool_call_parse`,
/// `tool_execution_loop`, `tool_result_followup`, and `real_alphacode_tool_smoke`
/// checkpoints (mirroring how the OpenAI-compatible tool probe derives all
/// four from one exchange).
pub async fn run_live_claude_native_tool_smoke(
    model: &str,
) -> anyhow::Result<crate::live_tests::LiveVerificationStage> {
    let started = std::time::Instant::now();
    let provider = build_native_claude_provider(model)?;

    // The OAuth runtime replaces caller-supplied tools with the fixed Claude
    // Code tool set, so target a built-in tool (`read`) that exists in both the
    // OAuth and API-key tool surfaces. The API-key path uses the schema we send
    // here directly.
    let tool_name = "read";
    let tools = vec![ToolDefinition {
        name: tool_name.to_string(),
        description: "Reads a file from the local filesystem.".to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {"file_path": {"type": "string"}},
            "required": ["file_path"],
            "additionalProperties": false
        }),
    }];
    let system = "You are a live provider tool smoke test. When asked to read a file, you MUST \
                  call the read tool with the given path. Do not answer in text first.";

    let first_turn = vec![Message {
        role: Role::User,
        content: vec![ContentBlock::Text {
            text: "Read the file at /tmp/auth_tool_probe.txt using the read tool. \
                   Call the tool now; do not answer in text."
                .to_string(),
            cache_control: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    }];

    let first = consume_native_stream(
        &provider,
        &first_turn,
        &tools,
        system,
        std::time::Duration::from_secs(90),
    )
    .await?;

    ensure!(
        !first.tool_calls.is_empty(),
        "native Claude tool smoke produced no tool call (stop_reason={:?}, text={:?})",
        first.stop_reason,
        crate::alphacode_base::util::truncate_str(first.text.trim(), 200)
    );
    let tool_call = first.tool_calls[0].clone();
    ensure!(
        tool_call.name == tool_name,
        "native Claude tool smoke called unexpected tool {:?} (expected {tool_name})",
        tool_call.name
    );
    let parsed_arguments = crate::alphacode_base::message::ToolCall::parse_streamed_input_to_object(
        if tool_call.input_json.trim().is_empty() {
            "{}"
        } else {
            tool_call.input_json.trim()
        },
    );
    ensure!(
        parsed_arguments.is_object(),
        "native Claude tool smoke produced non-object tool arguments: {:?}",
        tool_call.input_json
    );

    // Second turn: replay the assistant's tool_use and answer it with a
    // synthetic tool_result, then assert the model produces a final answer that
    // consumes the result. This is the `tool_result_followup` evidence.
    let mut followup = first_turn.clone();
    followup.push(Message {
        role: Role::Assistant,
        content: vec![ContentBlock::ToolUse {
            id: tool_call.id.clone(),
            name: tool_call.name.clone(),
            input: parsed_arguments.clone(),
            thought_signature: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    });
    followup.push(Message {
        role: Role::User,
        content: vec![ContentBlock::ToolResult {
            tool_use_id: tool_call.id.clone(),
            content: "TOOL_RESULT_TOKEN=42. Report this token back to confirm you read it."
                .to_string(),
            is_error: Some(false),
        }],
        timestamp: None,
        tool_duration_ms: None,
    });

    let second = consume_native_stream(
        &provider,
        &followup,
        &tools,
        system,
        std::time::Duration::from_secs(90),
    )
    .await?;

    ensure!(
        second.saw_message_end,
        "native Claude tool follow-up ended without a message_end event"
    );
    ensure!(
        second.text.contains("42"),
        "native Claude tool follow-up did not reflect the tool result token: {:?}",
        crate::alphacode_base::util::truncate_str(second.text.trim(), 200)
    );

    // Total usage spans both turns so spend accounting reflects the full
    // round-trip.
    let total_input = first.input_tokens + second.input_tokens;
    let total_output = first.output_tokens + second.output_tokens;
    let mut stage = crate::live_tests::LiveVerificationStage::passed(
        crate::live_tests::checkpoints::TOOL_CALL_PARSE,
    )
    .with_duration_ms(started.elapsed().as_millis() as u64)
    .with_evidence("model", serde_json::json!(model))
    .with_evidence("tool_name", serde_json::json!(tool_call.name))
    .with_evidence("tool_arguments", parsed_arguments)
    .with_evidence("followup_consumed_result", serde_json::json!(true));
    if total_input != 0 || total_output != 0 {
        stage = stage.with_evidence("usage", usage_evidence(total_input, total_output, 0, 0));
    }
    Ok(stage)
}

/// Stage: reasoning capability (observe-only).
///
/// Delegates to the shared [`run_live_native_provider_reasoning_smoke`] so the
/// native Claude runtime records whether the model streamed reasoning text
/// (extended thinking) or hid it behind an opaque signal.
pub async fn run_live_claude_native_reasoning_smoke(
    model: &str,
) -> anyhow::Result<crate::live_tests::LiveVerificationStage> {
    let provider = build_native_claude_provider(model)?;
    run_live_native_provider_reasoning_smoke(&provider, model, "Claude").await
}
