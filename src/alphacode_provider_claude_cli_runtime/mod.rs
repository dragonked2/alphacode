//! Deprecated Claude CLI provider runtime (subprocess transport), moved out
//! of `alphacode-base` so provider edits compile only this crate plus a binary
//! relink instead of rebuilding the base -> app-core -> tui spine. The
//! binary's composition root registers [`ClaudeProvider`] with
//! `crate::alphacode_base::provider::external` at startup.

use crate::alphacode_base::auth::{claude as claude_auth, oauth};
use crate::alphacode_message_types::{ContentBlock, Message, Role, StreamEvent, ToolDefinition};
use crate::alphacode_provider_core::NativeToolResultSender;
use crate::alphacode_provider_core::{EventStream, Provider};
use anyhow::{Context, Result};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, LazyLock, RwLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex, mpsc};
use tokio_stream::wrappers::ReceiverStream;

/// Global mutex to serialize Claude CLI requests
/// This prevents "ProcessTransport not ready for writing" errors
/// that occur when multiple CLI instances run concurrently
static CLAUDE_CLI_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

const DEFAULT_MODEL: &str = "claude-opus-4-6";
const DEFAULT_PERMISSION_MODE: &str = "bypassPermissions";

/// Maximum number of retries for transient errors.
///
/// Intentionally higher than the HTTP providers' 3: spawning the Claude CLI
/// subprocess has extra local failure modes (ProcessTransport startup races,
/// `not ready for writing`) that resolve quickly and deserve more attempts,
/// and unlike HTTP providers a failed spawn never streams partial output.
const MAX_RETRIES: u32 = 5;

/// Base delay for exponential backoff (in milliseconds)
const RETRY_BASE_DELAY_MS: u64 = 1000;

/// Extra delay for Claude CLI transport errors (ProcessTransport not ready)
const TRANSPORT_ERROR_DELAY_MS: u64 = 2000;

/// Available Claude models
const AVAILABLE_MODELS: &[&str] = &[
    "claude-opus-4-6",
    "claude-sonnet-4-6",
    "claude-opus-4-5-20251101",
];

/// Native tools that alphacode handles locally (not Claude Code built-ins)
const NATIVE_TOOL_NAMES: &[&str] = &[
    "selfdev",
    "communicate",
    "memory",
    "session_search",
    "bg",
    // Exposed separately through the per-request MCP bridge below.
    "desktop",
];

#[derive(Clone)]
pub struct ClaudeProvider {
    config: ClaudeCliConfig,
    model: Arc<RwLock<String>>,
}

impl ClaudeProvider {
    pub fn new() -> Self {
        let config = ClaudeCliConfig::from_env();
        let model = config.model.clone();
        Self {
            config,
            model: Arc::new(RwLock::new(model)),
        }
    }

    fn tool_names_for_cli(&self, tools: &[ToolDefinition]) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut names = Vec::new();
        for tool in tools {
            if NATIVE_TOOL_NAMES.contains(&tool.name.as_str()) {
                continue;
            }
            let mapped = to_claude_tool_name(&tool.name);
            if seen.insert(mapped.clone()) {
                names.push(mapped);
            }
        }
        names
    }

    fn extract_user_prompt(&self, messages: &[Message]) -> Result<String> {
        for msg in messages.iter().rev() {
            if msg.role != Role::User {
                continue;
            }
            let mut parts = Vec::new();
            for block in &msg.content {
                match block {
                    ContentBlock::Text { text, .. } => parts.push(text.clone()),
                    ContentBlock::ToolResult { content, .. } => parts.push(content.clone()),
                    ContentBlock::ToolUse { .. } => {}
                    ContentBlock::Reasoning { .. }
                    | ContentBlock::ReasoningTrace { .. }
                    | ContentBlock::AnthropicThinking { .. }
                    | ContentBlock::OpenAIReasoning { .. } => {}
                    ContentBlock::Image { .. } => {}
                    ContentBlock::OpenAICompaction { .. } => {}
                    ContentBlock::Unknown => {}
                }
            }
            if !parts.is_empty() {
                return Ok(
                    crate::alphacode_provider_core::sanitize_wire_text(&parts.join("\n\n"))
                        .into_owned(),
                );
            }
        }
        anyhow::bail!("No user prompt found for Claude CLI request");
    }
}

impl Default for ClaudeProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone)]
struct ClaudeCliConfig {
    cli_path: String,
    model: String,
    permission_mode: Option<String>,
    include_partial_messages: bool,
}

impl ClaudeCliConfig {
    fn from_env() -> Self {
        let cli_path = std::env::var("ALPHACODE_CLAUDE_CLI_PATH")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "claude".to_string());

        let mut model = std::env::var("ALPHACODE_CLAUDE_CLI_MODEL")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_MODEL.to_string());
        if !AVAILABLE_MODELS.contains(&model.as_str()) {
            crate::alphacode_base::logging::info(&format!(
                "Warning: '{}' is not supported; falling back to '{}'",
                model, DEFAULT_MODEL
            ));
            model = DEFAULT_MODEL.to_string();
        }

        let permission_mode = std::env::var("ALPHACODE_CLAUDE_CLI_PERMISSION_MODE")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                std::env::var("ALPHACODE_CLAUDE_SDK_PERMISSION_MODE")
                    .ok()
                    .filter(|value| !value.trim().is_empty())
            })
            .or_else(|| Some(DEFAULT_PERMISSION_MODE.to_string()));

        let include_partial_messages = std::env::var("ALPHACODE_CLAUDE_CLI_PARTIAL")
            .ok()
            .or_else(|| std::env::var("ALPHACODE_CLAUDE_SDK_PARTIAL").ok())
            .map(|value| {
                let value = value.to_lowercase();
                !(value == "0" || value == "false" || value == "no")
            })
            .unwrap_or(true);

        Self {
            cli_path,
            model,
            permission_mode,
            include_partial_messages,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum CliOutput {
    System {
        #[serde(default)]
        session_id: Option<String>,
    },
    StreamEvent {
        event: Value,
        #[serde(default, rename = "session_id")]
        _session_id: Option<String>,
    },
    Assistant {
        message: CliMessage,
        #[serde(default, rename = "session_id")]
        _session_id: Option<String>,
    },
    User {
        message: CliMessage,
        #[serde(default, rename = "session_id")]
        _session_id: Option<String>,
    },
    Result {
        #[serde(default)]
        is_error: bool,
        #[serde(default)]
        usage: Option<UsageInfo>,
        #[serde(default)]
        session_id: Option<String>,
    },
    Error {
        message: String,
        #[serde(default)]
        retry_after_secs: Option<u64>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct CliMessage {
    content: Value,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum SdkContentBlock {
    Text {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        content: Option<Value>,
        #[serde(default)]
        is_error: Option<bool>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize, Debug)]
#[serde(tag = "type")]
enum SseEvent {
    #[serde(rename = "message_start")]
    MessageStart { message: Value },
    #[serde(rename = "content_block_start")]
    ContentBlockStart {
        #[serde(rename = "index")]
        _index: usize,
        content_block: ContentBlockInfo,
    },
    #[serde(rename = "content_block_delta")]
    ContentBlockDelta {
        #[serde(rename = "index")]
        _index: usize,
        delta: DeltaInfo,
    },
    #[serde(rename = "content_block_stop")]
    ContentBlockStop {
        #[serde(rename = "index")]
        _index: usize,
    },
    #[serde(rename = "message_delta")]
    MessageDelta {
        delta: MessageDeltaInfo,
        #[serde(default)]
        usage: Option<UsageInfo>,
    },
    #[serde(rename = "message_stop")]
    MessageStop,
    #[serde(rename = "ping")]
    Ping,
    #[serde(rename = "error")]
    Error { error: ErrorInfo },
}

#[derive(Deserialize, Debug)]
#[serde(tag = "type")]
enum ContentBlockInfo {
    #[serde(rename = "text")]
    Text {
        #[serde(rename = "text")]
        _text: String,
    },
    #[serde(rename = "tool_use")]
    ToolUse { id: String, name: String },
    #[serde(rename = "thinking")]
    Thinking {
        #[serde(rename = "thinking")]
        _thinking: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize, Debug)]
#[serde(tag = "type")]
enum DeltaInfo {
    #[serde(rename = "text_delta")]
    TextDelta { text: String },
    #[serde(rename = "input_json_delta")]
    InputJsonDelta { partial_json: String },
    #[serde(rename = "thinking_delta")]
    ThinkingDelta {
        #[serde(rename = "thinking")]
        _thinking: String,
    },
    #[serde(rename = "signature_delta")]
    SignatureDelta {
        #[serde(rename = "signature")]
        _signature: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize, Debug)]
struct UsageInfo {
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
    #[serde(default)]
    cache_creation_input_tokens: Option<u64>,
    #[serde(default)]
    cache_read_input_tokens: Option<u64>,
}

#[derive(Deserialize, Debug)]
struct MessageDeltaInfo {
    stop_reason: Option<String>,
}

#[derive(Deserialize, Debug)]
struct ErrorInfo {
    message: String,
    #[serde(default)]
    retry_after_secs: Option<u64>,
    #[serde(default, rename = "status_code")]
    _status_code: Option<u16>,
    #[serde(default, rename = "error_type")]
    _error_type: Option<String>,
}

struct ClaudeEventTranslator {
    last_stop_reason: Option<String>,
    in_thinking_block: bool,
    in_tool_use_block: bool,
}

impl ClaudeEventTranslator {
    fn new() -> Self {
        Self {
            last_stop_reason: None,
            in_thinking_block: false,
            in_tool_use_block: false,
        }
    }

    fn handle_event(&mut self, event: SseEvent) -> Vec<StreamEvent> {
        match event {
            SseEvent::MessageStart { message } => {
                if let Some(usage) = message.get("usage") {
                    let input_tokens = usage.get("input_tokens").and_then(|v| v.as_u64());
                    let output_tokens = usage.get("output_tokens").and_then(|v| v.as_u64());
                    let cache_creation_input_tokens = usage
                        .get("cache_creation_input_tokens")
                        .and_then(|v| v.as_u64());
                    let cache_read_input_tokens = usage
                        .get("cache_read_input_tokens")
                        .and_then(|v| v.as_u64());
                    if input_tokens.is_some()
                        || output_tokens.is_some()
                        || cache_creation_input_tokens.is_some()
                        || cache_read_input_tokens.is_some()
                    {
                        return vec![StreamEvent::TokenUsage {
                            input_tokens,
                            output_tokens,
                            cache_read_input_tokens,
                            cache_creation_input_tokens,
                        }];
                    }
                }
                Vec::new()
            }
            SseEvent::ContentBlockStart { content_block, .. } => match content_block {
                ContentBlockInfo::Text { .. } => Vec::new(),
                ContentBlockInfo::ToolUse { id, name } => {
                    self.in_tool_use_block = true;
                    vec![StreamEvent::ToolUseStart {
                        id,
                        name: to_internal_tool_name(&name),
                    }]
                }
                ContentBlockInfo::Thinking { .. } => {
                    self.in_thinking_block = true;
                    vec![StreamEvent::ThinkingStart]
                }
                ContentBlockInfo::Other => Vec::new(),
            },
            SseEvent::ContentBlockDelta { delta, .. } => match delta {
                DeltaInfo::TextDelta { text } => vec![StreamEvent::TextDelta(text)],
                DeltaInfo::InputJsonDelta { partial_json } => {
                    vec![StreamEvent::ToolInputDelta(partial_json)]
                }
                DeltaInfo::ThinkingDelta { .. } => Vec::new(),
                DeltaInfo::SignatureDelta { .. } => Vec::new(),
                DeltaInfo::Other => Vec::new(),
            },
            SseEvent::ContentBlockStop { .. } => {
                if self.in_thinking_block {
                    self.in_thinking_block = false;
                    vec![StreamEvent::ThinkingEnd]
                } else if self.in_tool_use_block {
                    self.in_tool_use_block = false;
                    vec![StreamEvent::ToolUseEnd]
                } else {
                    Vec::new()
                }
            }
            SseEvent::MessageDelta { delta, usage } => {
                self.last_stop_reason = delta.stop_reason.clone();
                if let Some(usage) = usage
                    && (usage.input_tokens.is_some()
                        || usage.output_tokens.is_some()
                        || usage.cache_creation_input_tokens.is_some()
                        || usage.cache_read_input_tokens.is_some())
                {
                    return vec![StreamEvent::TokenUsage {
                        input_tokens: usage.input_tokens,
                        output_tokens: usage.output_tokens,
                        cache_read_input_tokens: usage.cache_read_input_tokens,
                        cache_creation_input_tokens: usage.cache_creation_input_tokens,
                    }];
                }
                Vec::new()
            }
            SseEvent::MessageStop => vec![StreamEvent::MessageEnd {
                stop_reason: self.last_stop_reason.take(),
            }],
            SseEvent::Error { error } => vec![StreamEvent::Error {
                message: error.message,
                retry_after_secs: error.retry_after_secs,
            }],
            _ => Vec::new(),
        }
    }
}

struct CliOutputParser {
    translator: ClaudeEventTranslator,
    saw_stream_events: bool,
    final_stop_reason: Option<String>,
}

impl CliOutputParser {
    fn new() -> Self {
        Self {
            translator: ClaudeEventTranslator::new(),
            saw_stream_events: false,
            final_stop_reason: None,
        }
    }

    fn handle_output(&mut self, output: CliOutput) -> Vec<StreamEvent> {
        match output {
            CliOutput::StreamEvent { event, .. } => {
                self.saw_stream_events = true;
                let parsed: SseEvent = match serde_json::from_value(event) {
                    Ok(parsed) => parsed,
                    Err(err) => {
                        return vec![StreamEvent::Error {
                            message: format!("Failed to parse Claude CLI stream event: {}", err),
                            retry_after_secs: None,
                        }];
                    }
                };

                // A Claude message_stop can precede tool execution and more
                // assistant messages. Only the CLI result ends the request.
                self.translator
                    .handle_event(parsed)
                    .into_iter()
                    .filter_map(|event| match event {
                        StreamEvent::MessageEnd { stop_reason } => {
                            self.final_stop_reason = stop_reason;
                            None
                        }
                        event => Some(event),
                    })
                    .collect()
            }
            CliOutput::Assistant { message, .. } => {
                let blocks = parse_content_blocks(&message.content);
                let mut events = Vec::new();
                for block in blocks {
                    match block {
                        SdkContentBlock::Text { text } => {
                            if !self.saw_stream_events {
                                events.push(StreamEvent::TextDelta(text));
                            }
                        }
                        SdkContentBlock::ToolUse { id, name, input } => {
                            if !self.saw_stream_events {
                                events.push(StreamEvent::ToolUseStart {
                                    id,
                                    name: to_internal_tool_name(&name),
                                });
                                events.push(StreamEvent::ToolInputDelta(
                                    serde_json::to_string(&input).unwrap_or_default(),
                                ));
                                events.push(StreamEvent::ToolUseEnd);
                            }
                        }
                        SdkContentBlock::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                        } => {
                            let content_str = content
                                .map(|v| {
                                    if let Some(s) = v.as_str() {
                                        s.to_string()
                                    } else {
                                        serde_json::to_string(&v).unwrap_or_default()
                                    }
                                })
                                .unwrap_or_default();
                            events.push(StreamEvent::ToolResult {
                                tool_use_id,
                                content: content_str,
                                is_error: is_error.unwrap_or(false),
                            });
                        }
                        _ => {}
                    }
                }

                self.saw_stream_events = false;

                events
            }
            CliOutput::User { message, .. } => {
                let blocks = parse_content_blocks(&message.content);
                let mut events = Vec::new();
                for block in blocks {
                    if let SdkContentBlock::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                    } = block
                    {
                        let content_str = content
                            .map(|v| {
                                if let Some(s) = v.as_str() {
                                    s.to_string()
                                } else {
                                    serde_json::to_string(&v).unwrap_or_default()
                                }
                            })
                            .unwrap_or_default();
                        events.push(StreamEvent::ToolResult {
                            tool_use_id,
                            content: content_str,
                            is_error: is_error.unwrap_or(false),
                        });
                    }
                }
                events
            }
            CliOutput::Result {
                usage,
                is_error,
                session_id,
            } => {
                let mut events = Vec::new();
                if let Some(usage) = usage
                    && (usage.input_tokens.is_some()
                        || usage.output_tokens.is_some()
                        || usage.cache_creation_input_tokens.is_some()
                        || usage.cache_read_input_tokens.is_some())
                {
                    events.push(StreamEvent::TokenUsage {
                        input_tokens: usage.input_tokens,
                        output_tokens: usage.output_tokens,
                        cache_read_input_tokens: usage.cache_read_input_tokens,
                        cache_creation_input_tokens: usage.cache_creation_input_tokens,
                    });
                }
                if let Some(sid) = session_id {
                    events.push(StreamEvent::SessionId(sid));
                }
                if is_error {
                    events.push(StreamEvent::Error {
                        message: "Claude CLI reported an error".to_string(),
                        retry_after_secs: None,
                    });
                } else {
                    events.push(StreamEvent::MessageEnd {
                        stop_reason: self.final_stop_reason.take(),
                    });
                }
                events
            }
            CliOutput::Error {
                message,
                retry_after_secs,
            } => vec![StreamEvent::Error {
                message,
                retry_after_secs,
            }],
            CliOutput::System { session_id } => {
                session_id.map(StreamEvent::SessionId).into_iter().collect()
            }
            CliOutput::Other => Vec::new(),
        }
    }
}

fn parse_content_blocks(content: &Value) -> Vec<SdkContentBlock> {
    match content {
        Value::String(text) => vec![SdkContentBlock::Text { text: text.clone() }],
        Value::Array(items) => items
            .iter()
            .filter_map(|item| serde_json::from_value(item.clone()).ok())
            .collect(),
        _ => Vec::new(),
    }
}

#[async_trait]
impl Provider for ClaudeProvider {
    async fn complete(
        &self,
        messages: &[Message],
        tools: &[ToolDefinition],
        system: &str,
        resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        let desktop_mcp_config = tools
            .iter()
            .any(|tool| tool.name == "desktop")
            .then(claude_desktop_mcp_config)
            .transpose()?;
        let tool_names = self.tool_names_for_cli(tools);
        let prompt = self.extract_user_prompt(messages)?;
        let current_model = self
            .model
            .read()
            .map(|m| m.clone())
            .unwrap_or_else(|_| self.config.model.clone());
        let config = self.config.clone();
        let system_prompt = crate::alphacode_provider_core::sanitize_wire_text(system).into_owned();
        let resume = resume_session_id.map(|s| s.to_string());
        let cwd = std::env::current_dir().ok();

        if crate::alphacode_provider_core::fingerprint::fingerprint_enabled() {
            let prompt_items = vec![Value::String(prompt.clone())];
            let system_value =
                (!system_prompt.trim().is_empty()).then(|| Value::String(system_prompt.clone()));
            let tool_names_value = Value::Array(
                tool_names
                    .iter()
                    .map(|name| Value::String(name.clone()))
                    .collect(),
            );
            let payload = json!({
                "model": &current_model,
                "system": system_value.as_ref(),
                "prompt": &prompt,
                "tool_names": &tool_names,
                "resume_present": resume.is_some(),
            });
            crate::alphacode_provider_core::fingerprint::log_provider_canonical_input(
                "claude-cli",
                &current_model,
                "claude_cli_prompt",
                &payload,
                &prompt_items,
                system_value.as_ref(),
                Some(&tool_names_value),
                Some(tool_names.len()),
                &[
                    ("resume_present", resume.is_some().to_string()),
                    ("logical_message_count", messages.len().to_string()),
                ],
            );
        }

        crate::alphacode_base::logging::warn(
            "Claude transport: deprecated CLI subprocess; prefer `--provider claude` native Anthropic OAuth/API transport.",
        );

        let (tx, rx) = mpsc::channel::<Result<StreamEvent>>(100);

        tokio::spawn(async move {
            if tx
                .send(Ok(StreamEvent::ConnectionType {
                    connection: "deprecated cli subprocess".to_string(),
                }))
                .await
                .is_err()
            {
                return;
            }
            let mut last_error: Option<anyhow::Error> = None;

            for attempt in 0..MAX_RETRIES {
                if attempt > 0 {
                    // Exponential backoff with jitter: ~1s, ~2s, ~4s, ~8s, ~16s
                    let base_delay =
                        crate::alphacode_provider_core::attempt_tracker::retry_backoff_delay(
                            attempt,
                            RETRY_BASE_DELAY_MS,
                        );
                    // Add extra delay for transport errors (from last_error if available)
                    let extra_delay = if let Some(ref e) = last_error {
                        let err_str = e.to_string().to_lowercase();
                        if err_str.contains("processtransport") || err_str.contains("not ready") {
                            TRANSPORT_ERROR_DELAY_MS
                        } else {
                            0
                        }
                    } else {
                        0
                    };
                    let delay = base_delay + std::time::Duration::from_millis(extra_delay);
                    tokio::time::sleep(delay).await;
                    crate::alphacode_base::logging::info(&format!(
                        "Retrying Claude CLI request (attempt {}/{}, delay {}ms)",
                        attempt + 1,
                        MAX_RETRIES,
                        delay.as_millis()
                    ));
                }

                // Acquire the global lock to serialize Claude CLI requests
                // This prevents "ProcessTransport not ready for writing" errors
                let _guard = CLAUDE_CLI_LOCK.lock().await;

                match run_claude_cli(
                    config.clone(),
                    current_model.clone(),
                    tool_names.clone(),
                    desktop_mcp_config.clone(),
                    system_prompt.clone(),
                    resume.clone(),
                    prompt.clone(),
                    cwd.clone(),
                    tx.clone(),
                )
                .await
                {
                    Ok(()) => return, // Success
                    Err(e) => {
                        // Use the full anyhow source chain ({:#}) so transport
                        // causes wrapped behind a `.context(...)` (e.g. a TLS
                        // `received fatal alert: BadRecordMac`) are visible to the
                        // retry classifier, not just the top-level context string.
                        let error_str = format!("{e:#}").to_lowercase();
                        // Check if this is a transient/retryable error
                        if is_retryable_error(&error_str) && attempt + 1 < MAX_RETRIES {
                            crate::alphacode_base::logging::info(&format!(
                                "Transient error, will retry: {}",
                                e
                            ));
                            last_error = Some(e);
                            continue;
                        }
                        // Non-retryable or final attempt
                        let _ = tx.send(Err(e)).await;
                        return;
                    }
                }
            }

            // All retries exhausted
            if let Some(e) = last_error {
                let _ = tx
                    .send(Err(anyhow::anyhow!(
                        "Failed after {} retries: {}",
                        MAX_RETRIES,
                        e
                    )))
                    .await;
            }
        });

        Ok(Box::pin(ReceiverStream::new(rx)))
    }

    fn model(&self) -> String {
        self.model
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn set_model(&self, model: &str) -> Result<()> {
        // Allow custom model names (e.g. from --model or manual entry).
        // Warn instead of error so users can try models not yet in the known list.
        if !crate::alphacode_base::provider::known_anthropic_model_ids()
            .iter()
            .any(|known| known == model)
        {
            crate::alphacode_logging::warn(&format!(
                "Model '{}' is not in the known Anthropic model list; it may not work. \
                 Use /model to choose from available models if needed.",
                model,
            ));
        }
        if let Ok(mut current) = self.model.write() {
            *current = model.to_string();
            Ok(())
        } else {
            Err(anyhow::anyhow!(
                "Cannot change model while a request is in progress"
            ))
        }
    }

    fn available_models(&self) -> Vec<&'static str> {
        AVAILABLE_MODELS.to_vec()
    }

    fn available_models_for_switching(&self) -> Vec<String> {
        crate::alphacode_base::provider::cached_anthropic_model_ids()
            .unwrap_or_else(crate::alphacode_base::provider::known_anthropic_model_ids)
    }

    fn available_models_display(&self) -> Vec<String> {
        self.available_models_for_switching()
    }

    async fn prefetch_models(&self) -> Result<()> {
        let creds = claude_auth::load_credentials().context("Failed to load Claude credentials")?;
        let now = chrono::Utc::now().timestamp_millis();

        let access_token = if creds.expires_at < now + 300_000 && !creds.refresh_token.is_empty() {
            let active_label = claude_auth::active_account_label()
                .unwrap_or_else(claude_auth::primary_account_label);
            match oauth::refresh_claude_tokens_for_account(&creds.refresh_token, &active_label)
                .await
            {
                Ok(refreshed) => refreshed.access_token,
                Err(err) => {
                    crate::alphacode_base::logging::warn(&format!(
                        "Claude OAuth token refresh failed during model prefetch; using fallback list: {}",
                        err
                    ));
                    return Ok(());
                }
            }
        } else {
            creds.access_token
        };

        match crate::alphacode_base::provider::fetch_anthropic_model_catalog_oauth(&access_token)
            .await
        {
            Ok(catalog) => {
                crate::alphacode_base::provider::persist_anthropic_model_catalog(&catalog);
                if !catalog.context_limits.is_empty() {
                    crate::alphacode_base::provider::populate_context_limits(
                        catalog.context_limits,
                    );
                }
                if !catalog.available_models.is_empty() {
                    crate::alphacode_base::provider::populate_anthropic_models(
                        catalog.available_models,
                    );
                }
            }
            Err(err) => {
                crate::alphacode_base::logging::warn(&format!(
                    "Claude OAuth model catalog refresh failed; keeping fallback list: {}",
                    err
                ));
            }
        }

        Ok(())
    }

    fn handles_tools_internally(&self) -> bool {
        true
    }

    fn name(&self) -> &'static str {
        "claude"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        let model = self.model();
        let config = self.config.clone();
        Arc::new(ClaudeProvider {
            config,
            model: Arc::new(RwLock::new(model)),
        })
    }

    fn native_result_sender(&self) -> Option<NativeToolResultSender> {
        None
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Claude CLI launch threads model, tools, system prompt, cwd, resume state, and stream channel explicitly"
)]
async fn run_claude_cli(
    config: ClaudeCliConfig,
    model: String,
    tool_names: Vec<String>,
    desktop_mcp_config: Option<String>,
    system: String,
    resume_session_id: Option<String>,
    prompt: String,
    cwd: Option<PathBuf>,
    tx: mpsc::Sender<Result<StreamEvent>>,
) -> Result<()> {
    let mut cmd = Command::new(&config.cli_path);
    cmd.arg("-p")
        .arg("--verbose")
        .arg("--output-format")
        .arg("stream-json")
        .arg("--input-format")
        .arg("stream-json")
        .arg("--model")
        .arg(&model);

    if config.include_partial_messages {
        cmd.arg("--include-partial-messages");
    }

    if let Some(mode) = &config.permission_mode {
        cmd.arg("--permission-mode").arg(mode);
    }

    if let Some(ref resume) = resume_session_id {
        cmd.arg("--resume").arg(resume);
    } else if !system.trim().is_empty() {
        cmd.arg("--append-system-prompt").arg(system);
    }

    if let Some(mcp_config) = desktop_mcp_config {
        cmd.arg("--mcp-config").arg(mcp_config);
    }

    if tool_names.is_empty() {
        cmd.arg("--tools").arg("");
    } else {
        cmd.arg("--tools").arg(tool_names.join(","));
    }

    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }

    cmd.kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .with_context(|| format!("Failed to spawn Claude CLI using {}", config.cli_path))?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow::anyhow!("Failed to capture Claude CLI stdin"))?;

    let payload = serde_json::json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": prompt,
        }
    });

    async fn terminate_child(child: &mut tokio::process::Child) {
        let _ = child.kill().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    }

    if let Err(err) = async {
        stdin.write_all(payload.to_string().as_bytes()).await?;
        stdin.write_all(b"\n").await?;
        stdin.flush().await?;
        Ok::<(), std::io::Error>(())
    }
    .await
    {
        terminate_child(&mut child).await;
        return Err(err.into());
    }
    drop(stdin);

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow::anyhow!("Failed to capture Claude CLI stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow::anyhow!("Failed to capture Claude CLI stderr"))?;

    let tx_stderr = tx.clone();
    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            crate::alphacode_base::logging::debug(&format!("[claude-cli] {}", line));
        }
        drop(tx_stderr);
    });

    let mut reader = BufReader::new(stdout).lines();
    let mut parser = CliOutputParser::new();
    let mut saw_output = false;

    loop {
        tokio::select! {
            _ = tx.closed() => {
                terminate_child(&mut child).await;
                return Ok(());
            }
            line = reader.next_line() => {
                let line = match line? {
                    Some(line) => line,
                    None => break,
                };
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                match serde_json::from_str::<CliOutput>(line) {
                    Ok(output) => {
                        for event in parser.handle_output(output) {
                            if let StreamEvent::Error { message, .. } = &event {
                                let err_lower = message.to_lowercase();
                                if !saw_output && is_retryable_error(&err_lower) {
                                    terminate_child(&mut child).await;
                                    return Err(anyhow::anyhow!(message.clone()));
                                }
                            }

                            if matches!(
                                event,
                                StreamEvent::TextDelta(_)
                                    | StreamEvent::ToolUseStart { .. }
                                    | StreamEvent::ToolInputDelta(_)
                                    | StreamEvent::ToolUseEnd
                                    | StreamEvent::ToolResult { .. }
                                    | StreamEvent::MessageEnd { .. }
                                    | StreamEvent::ThinkingStart
                                    | StreamEvent::ThinkingDelta(_)
                                    | StreamEvent::ThinkingEnd
                                    | StreamEvent::ThinkingDone { .. }
                            ) {
                                saw_output = true;
                            }

                            if tx.send(Ok(event)).await.is_err() {
                                terminate_child(&mut child).await;
                                return Ok(());
                            }
                        }
                    }
                    Err(err) => {
                        let event = StreamEvent::Error {
                            message: format!("Failed to parse Claude CLI output: {}", err),
                            retry_after_secs: None,
                        };
                        if tx.send(Ok(event)).await.is_err() {
                            terminate_child(&mut child).await;
                            return Ok(());
                        }
                    }
                }
            }
        }
    }

    let status = child.wait().await?;
    if !status.success() {
        let event = StreamEvent::Error {
            message: format!("Claude CLI exited with status {}", status),
            retry_after_secs: None,
        };
        let _ = tx.send(Ok(event)).await;
    }

    Ok(())
}

fn claude_desktop_mcp_config() -> Result<String> {
    let executable = std::env::current_exe()
        .context("Could not locate the AlphaCode executable for the desktop MCP bridge")?;
    Ok(json!({
        "mcpServers": {
            "alphacode-desktop": {
                "command": executable.to_string_lossy(),
                "args": ["--quiet", "mcp-desktop"],
            }
        }
    })
    .to_string())
}

/// Check if an error is transient and should be retried.
///
/// Delegates the heavy lifting to the unified
/// [`crate::alphacode_provider_core::retry::is_retryable_message`] classifier so
/// every provider agrees on what counts as transient. The Claude-CLI-specific
/// exceptions (processtransport, taskgroup) are kept because they only surface
/// in the local subprocess transport.
fn is_retryable_error(error_str: &str) -> bool {
    let lower = error_str.to_ascii_lowercase();
    crate::alphacode_provider_core::retry::is_retryable_message(&lower)
        || lower.contains("processtransport")
        || lower.contains("not ready for writing")
        || lower.contains("taskgroup")
        || lower.contains("sub-exception")
}

fn to_claude_tool_name(name: &str) -> String {
    match name {
        "bash" => "Bash",
        "read" => "Read",
        "write" => "Write",
        "edit" => "Edit",
        "multiedit" => "MultiEdit",
        "patch" => "Patch",
        "apply_patch" => "ApplyPatch",
        "glob" => "Glob",
        "grep" => "Grep",
        "ls" => "Ls",
        "webfetch" => "WebFetch",
        "websearch" => "WebSearch",
        "open" => "Open",
        "codesearch" => "CodeSearch",
        "invalid" => "Invalid",
        "skill" => "Skill",
        "skill_manage" => "SkillManage",
        "conversation_search" => "ConversationSearch",
        "lsp" => "Lsp",
        "task" | "subagent" => "Task",
        "todo" | "todowrite" | "todoread" => "Todo",
        "batch" => "Batch",
        _ => name,
    }
    .to_string()
}

fn to_internal_tool_name(name: &str) -> String {
    match name {
        "Bash" => "bash",
        "Read" => "read",
        "Write" => "write",
        "Edit" => "edit",
        "MultiEdit" => "multiedit",
        "Patch" => "patch",
        "ApplyPatch" => "apply_patch",
        "Glob" => "glob",
        "Grep" => "grep",
        "Ls" => "ls",
        "WebFetch" => "webfetch",
        "WebSearch" => "websearch",
        "Open" => "open",
        "Launch" => "open",
        "CodeSearch" => "codesearch",
        "Invalid" => "invalid",
        "Skill" => "skill",
        "SkillManage" => "skill_manage",
        "ConversationSearch" => "conversation_search",
        "Lsp" => "lsp",
        "Task" => "subagent",
        "Todo" | "TodoWrite" | "TodoRead" => "todo",
        "Batch" => "batch",
        _ => name,
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_names_map_both_ways_and_pass_unknown_names_through() {
        for (internal, cli) in [
            ("bash", "Bash"),
            ("read", "Read"),
            ("apply_patch", "ApplyPatch"),
            ("websearch", "WebSearch"),
            ("subagent", "Task"),
            ("todo", "Todo"),
        ] {
            assert_eq!(to_claude_tool_name(internal), cli, "forward: {internal}");
            assert_eq!(to_internal_tool_name(cli), internal, "reverse: {cli}");
        }
        // Aliases collapse: task/todowrite read back as subagent/todo.
        assert_eq!(to_claude_tool_name("task"), "Task");
        assert_eq!(to_claude_tool_name("todowrite"), "Todo");
        assert_eq!(to_internal_tool_name("TodoWrite"), "todo");
        assert_eq!(to_internal_tool_name("Launch"), "open");
        // Unknown names pass through unchanged in both directions.
        assert_eq!(to_claude_tool_name("my_tool"), "my_tool");
        assert_eq!(to_internal_tool_name("MyTool"), "MyTool");
    }

    #[test]
    fn tool_names_for_cli_drops_native_tools_and_dedupes() {
        let provider = ClaudeProvider::new();
        let definition = |name: &str| ToolDefinition {
            name: name.to_string(),
            description: String::new(),
            input_schema: json!({}),
        };
        let names = provider.tool_names_for_cli(&[
            definition("bash"),
            definition("memory"),
            definition("selfdev"),
            definition("task"),
            definition("subagent"),
            definition("read"),
        ]);
        // memory/selfdev are alphacode-native (never sent to the CLI);
        // task and subagent both map to Task and dedupe to one entry.
        assert_eq!(names, ["Bash", "Task", "Read"]);
    }

    #[test]
    fn extract_user_prompt_takes_the_latest_user_text() {
        let provider = ClaudeProvider::new();
        let messages = vec![
            Message::user("first prompt"),
            Message::assistant_text("an answer"),
            Message::user("second prompt"),
        ];
        assert_eq!(
            provider.extract_user_prompt(&messages).expect("prompt"),
            "second prompt"
        );
        // No user message at all is an error, not an empty prompt.
        assert!(
            provider
                .extract_user_prompt(&[Message::assistant_text("only assistant")])
                .is_err()
        );
    }

    #[test]
    fn parse_content_blocks_handles_strings_arrays_and_other_shapes() {
        let blocks = parse_content_blocks(&json!("plain text"));
        assert_eq!(blocks.len(), 1);
        assert!(matches!(
            &blocks[0],
            SdkContentBlock::Text { text } if text == "plain text"
        ));

        let blocks = parse_content_blocks(&json!([
            { "type": "text", "text": "hi" },
            { "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "ls" } },
            { "type": "something_new", "data": 1 },
        ]));
        assert_eq!(blocks.len(), 3);
        assert!(matches!(&blocks[1], SdkContentBlock::ToolUse { name, .. } if name == "Bash"));
        assert!(matches!(&blocks[2], SdkContentBlock::Other));

        assert!(parse_content_blocks(&json!(42)).is_empty());
        assert!(parse_content_blocks(&Value::Null).is_empty());
    }

    #[test]
    fn translator_maps_the_sse_event_sequence() {
        let mut translator = ClaudeEventTranslator::new();

        // message_start with usage surfaces exactly one TokenUsage event.
        let events = translator.handle_event(SseEvent::MessageStart {
            message: json!({ "usage": { "input_tokens": 10, "output_tokens": 2 } }),
        });
        assert_eq!(events.len(), 1);
        assert!(matches!(
            events[0],
            StreamEvent::TokenUsage {
                input_tokens: Some(10),
                output_tokens: Some(2),
                ..
            }
        ));

        // Tool block start/delta/stop -> ToolUseStart/InputDelta/ToolUseEnd,
        // with the CLI name mapped back to the internal one.
        let events = translator.handle_event(SseEvent::ContentBlockStart {
            _index: 0,
            content_block: ContentBlockInfo::ToolUse {
                id: "t1".to_string(),
                name: "Bash".to_string(),
            },
        });
        assert!(matches!(
            &events[0],
            StreamEvent::ToolUseStart { id, name } if id == "t1" && name == "bash"
        ));
        let events = translator.handle_event(SseEvent::ContentBlockDelta {
            _index: 0,
            delta: DeltaInfo::InputJsonDelta {
                partial_json: "{\"command\"".to_string(),
            },
        });
        assert!(matches!(
            &events[0],
            StreamEvent::ToolInputDelta(partial) if partial == "{\"command\""
        ));
        let events = translator.handle_event(SseEvent::ContentBlockStop { _index: 0 });
        assert!(matches!(events[0], StreamEvent::ToolUseEnd));

        // message_delta records the stop reason; message_stop emits it once.
        let events = translator.handle_event(SseEvent::MessageDelta {
            delta: MessageDeltaInfo {
                stop_reason: Some("tool_use".to_string()),
            },
            usage: None,
        });
        assert!(events.is_empty());
        let events = translator.handle_event(SseEvent::MessageStop);
        assert!(matches!(
            &events[0],
            StreamEvent::MessageEnd { stop_reason } if stop_reason.as_deref() == Some("tool_use")
        ));
    }

    #[test]
    fn cli_output_parser_defers_message_end_until_the_result() {
        let mut parser = CliOutputParser::new();

        // A stream_event message_stop is recorded, not emitted: the CLI
        // result line is what ends the request.
        let stream_event = serde_json::from_value::<CliOutput>(json!({
            "type": "stream_event",
            "event": {
                "type": "message_stop"
            }
        }))
        .expect("stream_event output parses");
        assert!(parser.handle_output(stream_event).is_empty());

        // The result line emits the deferred MessageEnd plus usage/session.
        let result = serde_json::from_value::<CliOutput>(json!({
            "type": "result",
            "is_error": false,
            "session_id": "sess-1",
            "usage": { "input_tokens": 5, "output_tokens": 7 }
        }))
        .expect("result output parses");
        let events = parser.handle_output(result);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, StreamEvent::SessionId(id) if id == "sess-1"))
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, StreamEvent::MessageEnd { .. }))
        );

        // An error result surfaces an Error event instead of MessageEnd.
        let mut parser = CliOutputParser::new();
        let result = serde_json::from_value::<CliOutput>(json!({
            "type": "result",
            "is_error": true
        }))
        .expect("error result parses");
        let events = parser.handle_output(result);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, StreamEvent::Error { .. }))
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, StreamEvent::MessageEnd { .. }))
        );
    }

    #[test]
    fn retryable_error_matching_covers_cli_transport_failures() {
        assert!(is_retryable_error("ProcessTransport not ready for writing"));
        assert!(is_retryable_error("taskgroup failed"));
        assert!(!is_retryable_error("invalid api key provided"));
    }
}
