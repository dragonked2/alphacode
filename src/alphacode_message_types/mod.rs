#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ToolCall {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub input: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
    /// Gemini 3 thought signature attached to this tool call, replayed on
    /// later turns so the Cloud Code backend accepts the function call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
}

/// Tool definition advertised to model providers.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ToolDefinition {
    pub name: String,
    /// Prompt-visible text sent to the model by provider adapters.
    /// Approximate prompt cost: description.len() / 4. Use
    /// ToolDefinition::description_token_estimate() when reviewing tool bloat.
    pub description: String,
    pub input_schema: serde_json::Value,
}

impl ToolDefinition {
    /// Serialized size of the full tool definition payload sent to providers.
    pub fn prompt_chars(&self) -> usize {
        // Count the serialized bytes directly: schema selection repeatedly
        // asks for this size and does not need an owned JSON buffer.
        struct ByteCounter(usize);

        impl std::io::Write for ByteCounter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0 = self.0.saturating_add(bytes.len());
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let mut counter = ByteCounter(0);
        if serde_json::to_writer(&mut counter, self).is_ok() {
            counter.0
        } else {
            // Retain the previous infallible estimate if serialization ever
            // gains a fallible field.
            format!(
                "{{\"name\":{},\"description\":{},\"input_schema\":{}}}",
                serde_json::Value::String(self.name.clone()),
                serde_json::Value::String(self.description.clone()),
                self.input_schema,
            )
            .len()
        }
    }

    /// Approximate prompt-token cost of this tool's top-level description.
    ///
    /// This uses alphacode's standard chars/4 heuristic, matching other token
    /// budget estimates in the codebase.
    pub fn description_token_estimate(&self) -> usize {
        estimate_tokens(&self.description)
    }

    /// Approximate prompt-token cost of the full tool definition payload.
    pub fn prompt_token_estimate(&self) -> usize {
        self.prompt_chars() / APPROX_CHARS_PER_TOKEN
    }

    pub fn aggregate_prompt_chars(defs: &[ToolDefinition]) -> usize {
        defs.iter().map(Self::prompt_chars).sum()
    }

    pub fn aggregate_prompt_token_estimate(defs: &[ToolDefinition]) -> usize {
        defs.iter().map(Self::prompt_token_estimate).sum()
    }
}

const APPROX_CHARS_PER_TOKEN: usize = 4;

fn estimate_tokens(s: &str) -> usize {
    s.len() / APPROX_CHARS_PER_TOKEN
}

/// Role in conversation
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
    /// A role written by a newer build. Deserializing it must not kill
    /// the whole session snapshot; it is skipped/ignored by consumers
    /// that only understand user/assistant turns.
    #[serde(other)]
    Unknown,
}

/// A message in the conversation
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<ContentBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_duration_ms: Option<u64>,
}

/// Cache control metadata for prompt caching
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CacheControl {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl: Option<String>,
}

impl CacheControl {
    pub fn ephemeral(ttl: Option<String>) -> Self {
        Self {
            kind: "ephemeral".to_string(),
            ttl,
        }
    }
}

/// Content block within a message
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
    /// Hidden reasoning content used for providers that require it (not displayed)
    Reasoning {
        text: String,
    },
    /// History-only reasoning trace. Captured purely so the model's thinking is
    /// preserved in the transcript for later recall/debugging. Unlike
    /// `Reasoning`/`AnthropicThinking`/`OpenAIReasoning`, this block is never
    /// replayed back to any provider, so it carries no token cost on later turns
    /// and cannot trigger provider-side "unsigned thinking" rejections.
    ReasoningTrace {
        text: String,
    },
    /// Anthropic signed thinking content. Anthropic requires the signature when
    /// replaying thinking blocks in future request context.
    AnthropicThinking {
        thinking: String,
        signature: String,
    },
    /// OpenAI Responses reasoning item. When `store=false`, OpenAI returns
    /// encrypted reasoning content so clients can replay reasoning state in
    /// future turns by sending the native reasoning item back in `input`.
    OpenAIReasoning {
        id: String,
        summary: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        encrypted_content: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        status: Option<String>,
    },
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
        /// Gemini 3 "thought signature" for this function call. The Antigravity
        /// / Cloud Code backend requires the original signature to be replayed
        /// on the matching `functionCall` part in subsequent turns, otherwise it
        /// rejects the request ("Function call is missing a thought_signature").
        /// Empty/None for providers that do not use thought signatures.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thought_signature: Option<String>,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        is_error: Option<bool>,
    },
    Image {
        media_type: String,
        data: String,
    },
    /// Hidden OpenAI Responses compaction item used to preserve native
    /// compaction state across turns/saves when alphacode explicitly triggers it.
    OpenAICompaction {
        encrypted_content: String,
    },
    /// A block type written by a newer build. Without this, one unknown
    /// block made the entire session snapshot unparseable (silent .bak
    /// rollback or a lost journal entry). The payload is not preserved
    /// — this build cannot interpret it — but the rest of the
    /// transcript survives, and consumers skip the placeholder.
    #[serde(other)]
    Unknown,
}

impl Message {
    pub fn user(text: &str) -> Self {
        Self {
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
                cache_control: None,
            }],
            timestamp: Some(chrono::Utc::now()),
            tool_duration_ms: None,
        }
    }

    pub fn user_with_images(text: &str, images: Vec<(String, String)>) -> Self {
        let mut content: Vec<ContentBlock> = images
            .into_iter()
            .map(|(media_type, data)| ContentBlock::Image { media_type, data })
            .collect();
        content.push(ContentBlock::Text {
            text: text.to_string(),
            cache_control: None,
        });
        Self {
            role: Role::User,
            content,
            timestamp: Some(chrono::Utc::now()),
            tool_duration_ms: None,
        }
    }

    pub fn assistant_text(text: &str) -> Self {
        Self {
            role: Role::Assistant,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
                cache_control: None,
            }],
            timestamp: Some(chrono::Utc::now()),
            tool_duration_ms: None,
        }
    }

    pub fn tool_result(tool_use_id: &str, content: &str, is_error: bool) -> Self {
        Self::tool_result_with_duration(tool_use_id, content, is_error, None)
    }

    pub fn tool_result_with_duration(
        tool_use_id: &str,
        content: &str,
        is_error: bool,
        tool_duration_ms: Option<u64>,
    ) -> Self {
        Self {
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: tool_use_id.to_string(),
                content: content.to_string(),
                is_error: if is_error { Some(true) } else { None },
            }],
            timestamp: Some(chrono::Utc::now()),
            tool_duration_ms,
        }
    }

    /// Format a timestamp deterministically in UTC for injection into model-visible content.
    pub fn format_timestamp(ts: &chrono::DateTime<chrono::Utc>) -> String {
        ts.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }

    pub fn format_duration(duration_ms: u64) -> String {
        match duration_ms {
            0..=999 => format!("{}ms", duration_ms),
            1_000..=9_999 => format!("{:.1}s", duration_ms as f64 / 1000.0),
            10_000..=59_999 => format!("{}s", duration_ms / 1000),
            _ => {
                let total_seconds = duration_ms / 1000;
                let minutes = total_seconds / 60;
                let seconds = total_seconds % 60;
                if seconds == 0 {
                    format!("{}m", minutes)
                } else {
                    format!("{}m {}s", minutes, seconds)
                }
            }
        }
    }

    pub fn is_internal_system_reminder(&self) -> bool {
        self.content
            .iter()
            .find_map(|block| match block {
                ContentBlock::Text { text, .. } => Some(text.trim_start()),
                _ => None,
            })
            .is_some_and(|text| text.starts_with("<system-reminder>"))
    }

    fn should_skip_timestamp_injection(&self) -> bool {
        self.is_internal_system_reminder()
    }

    fn tool_result_tag(&self, ts: &chrono::DateTime<chrono::Utc>) -> String {
        match self.tool_duration_ms {
            Some(duration_ms) => {
                let duration_ms_i64 = i64::try_from(duration_ms).unwrap_or(i64::MAX);
                let start_ts = ts
                    .checked_sub_signed(chrono::Duration::milliseconds(duration_ms_i64))
                    .unwrap_or(*ts);
                format!(
                    "[tool timing: start={} finish={} duration={}]",
                    Self::format_timestamp(&start_ts),
                    Self::format_timestamp(ts),
                    Self::format_duration(duration_ms)
                )
            }
            None => format!("[{}]", Self::format_timestamp(ts)),
        }
    }

    /// Return a copy of messages with timestamps injected into user-role text content.
    /// Tool results get a stable UTC timing header prepended to content.
    /// User text messages get a stable UTC timestamp prepended to the first text block.
    pub fn with_timestamps(messages: &[Message]) -> Vec<Message> {
        messages
            .iter()
            .map(|msg| {
                let Some(ts) = msg.timestamp else {
                    return msg.clone();
                };
                if msg.role != Role::User || msg.should_skip_timestamp_injection() {
                    return msg.clone();
                }
                let mut stamped = msg.clone();
                for block in &mut stamped.content {
                    match block {
                        ContentBlock::Text { text, .. } => {
                            *text = format!("[{}] {text}", Self::format_timestamp(&ts));
                            break;
                        }
                        ContentBlock::ToolResult { content, .. } => {
                            *content = format!("{} {content}", msg.tool_result_tag(&ts));
                            break;
                        }
                        _ => {}
                    }
                }
                stamped
            })
            .collect()
    }
}

/// Injected where a `ToolUse` has no matching `ToolResult`.
///
/// Deliberately does not claim "session interrupted": the repair pass that emits
/// this has no evidence of *why* the result is absent. It fires after a genuine
/// interruption, but equally when a result was never persisted, when a resume
/// hit a mismatch, or when another pass stripped the block. A bug report cited
/// this exact wording ("session interrupted before tool execution completed") as
/// proof the bash tool had failed, and the investigation went to the shell
/// runtime instead of the transcript. Name the observable fact and the action the
/// caller can take, and leave causation to the logs that record it.
pub const TOOL_OUTPUT_MISSING_TEXT: &str = "Tool result missing from the conversation history. The call did not record an output \
     (it may have been interrupted, or the result was not persisted). Check the session log \
     for this tool call id before assuming the command did not run — a side effect may still \
     have been applied.";

const STABLE_HASH_SEED: u64 = 0xcbf29ce484222325;
const STABLE_HASH_PRIME: u64 = 0x100000001b3;

fn stable_hash_bytes(bytes: &[u8]) -> u64 {
    let mut hash = STABLE_HASH_SEED;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(STABLE_HASH_PRIME);
    }
    hash
}

pub fn extend_stable_hash(acc: u64, next: u64) -> u64 {
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&acc.to_le_bytes());
    bytes[8..].copy_from_slice(&next.to_le_bytes());
    stable_hash_bytes(&bytes)
}

pub fn stable_message_hash(message: &Message) -> u64 {
    // Hash the exact JSON byte stream without allocating another copy of large
    // tool results, images or reasoning payloads.
    struct HashWriter(u64);

    impl std::io::Write for HashWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            for byte in bytes {
                self.0 ^= *byte as u64;
                self.0 = self.0.wrapping_mul(STABLE_HASH_PRIME);
            }
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut writer = HashWriter(STABLE_HASH_SEED);
    match serde_json::to_writer(&mut writer, message) {
        Ok(()) => writer.0,
        Err(_) => stable_hash_bytes(format!("{:?}", message).as_bytes()),
    }
}

/// Project a message down to the fields that actually influence a provider's
/// KV-cache key, dropping harness-only / volatile metadata.
///
/// Providers never receive `Message.timestamp`, `Message.tool_duration_ms`,
/// history-only `ReasoningTrace` blocks, or the positional `cache_control`
/// ephemeral breakpoint markers. Hashing the raw `Message` therefore reports
/// spurious `harness:_prefix_changed` cache misses whenever one of those
/// fields differs on an already-sent boundary message even though the bytes
/// sent upstream are unchanged. A confirmed production instance: persisted
/// memory-injection messages are stored with a slightly later timestamp than
/// the in-flight copy hashed for the request signature, so the raw hash of
/// the same message differed across turns and falsely flagged a prefix edit.
///
/// For user messages the human-readable timestamp is already baked into the
/// text by `Message::with_timestamps` before this projection runs (and
/// system-reminder messages skip timestamp injection entirely), so removing
/// the struct-level `timestamp` field cannot hide a real content change.
pub fn cache_relevant_message(message: &Message) -> impl serde::Serialize + '_ {
    CacheRelevantMessage(message)
}

/// Borrowed serialization view that omits history-only and volatile metadata
/// without cloning large text/tool/image payloads into a `serde_json::Value`.
struct CacheRelevantMessage<'a>(&'a Message);

impl serde::Serialize for CacheRelevantMessage<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;

        let mut map = serializer.serialize_map(Some(2))?;
        // serde_json::Value sorts object keys, so retain the same order here.
        map.serialize_entry("content", &CacheRelevantContent(&self.0.content))?;
        map.serialize_entry("role", &self.0.role)?;
        map.end()
    }
}

struct CacheRelevantContent<'a>(&'a [ContentBlock]);

impl serde::Serialize for CacheRelevantContent<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;

        let visible_count = self
            .0
            .iter()
            .filter(|block| !matches!(block, ContentBlock::ReasoningTrace { .. }))
            .count();
        let mut sequence = serializer.serialize_seq(Some(visible_count))?;
        for block in self.0 {
            if !matches!(block, ContentBlock::ReasoningTrace { .. }) {
                sequence.serialize_element(&CacheRelevantBlock(block))?;
            }
        }
        sequence.end()
    }
}

struct CacheRelevantBlock<'a>(&'a ContentBlock);

impl serde::Serialize for CacheRelevantBlock<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;

        match self.0 {
            ContentBlock::Text { text, .. } => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("text", text)?;
                map.serialize_entry("type", "text")?;
                map.end()
            }
            ContentBlock::Reasoning { text } => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("text", text)?;
                map.serialize_entry("type", "reasoning")?;
                map.end()
            }
            ContentBlock::ReasoningTrace { .. } => Err(serde::ser::Error::custom(
                "history-only reasoning trace must be omitted",
            )),
            ContentBlock::AnthropicThinking {
                thinking,
                signature,
            } => {
                let mut map = serializer.serialize_map(Some(3))?;
                map.serialize_entry("signature", signature)?;
                map.serialize_entry("thinking", thinking)?;
                map.serialize_entry("type", "anthropic_thinking")?;
                map.end()
            }
            ContentBlock::OpenAIReasoning {
                id,
                summary,
                encrypted_content,
                status,
            } => {
                let size =
                    3 + usize::from(encrypted_content.is_some()) + usize::from(status.is_some());
                let mut map = serializer.serialize_map(Some(size))?;
                if let Some(encrypted_content) = encrypted_content {
                    map.serialize_entry("encrypted_content", encrypted_content)?;
                }
                map.serialize_entry("id", id)?;
                if let Some(status) = status {
                    map.serialize_entry("status", status)?;
                }
                map.serialize_entry("summary", summary)?;
                map.serialize_entry("type", "open_a_i_reasoning")?;
                map.end()
            }
            ContentBlock::ToolUse {
                id,
                name,
                input,
                thought_signature,
            } => {
                let size = 4 + usize::from(thought_signature.is_some());
                let mut map = serializer.serialize_map(Some(size))?;
                map.serialize_entry("id", id)?;
                map.serialize_entry("input", input)?;
                map.serialize_entry("name", name)?;
                if let Some(thought_signature) = thought_signature {
                    map.serialize_entry("thought_signature", thought_signature)?;
                }
                map.serialize_entry("type", "tool_use")?;
                map.end()
            }
            ContentBlock::ToolResult {
                tool_use_id,
                content,
                is_error,
            } => {
                let size = 3 + usize::from(is_error.is_some());
                let mut map = serializer.serialize_map(Some(size))?;
                map.serialize_entry("content", content)?;
                if let Some(is_error) = is_error {
                    map.serialize_entry("is_error", is_error)?;
                }
                map.serialize_entry("tool_use_id", tool_use_id)?;
                map.serialize_entry("type", "tool_result")?;
                map.end()
            }
            ContentBlock::Image { media_type, data } => {
                let mut map = serializer.serialize_map(Some(3))?;
                map.serialize_entry("data", data)?;
                map.serialize_entry("media_type", media_type)?;
                map.serialize_entry("type", "image")?;
                map.end()
            }
            ContentBlock::OpenAICompaction { encrypted_content } => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("encrypted_content", encrypted_content)?;
                map.serialize_entry("type", "open_a_i_compaction")?;
                map.end()
            }
            ContentBlock::Unknown => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("type", "unknown")?;
                map.end()
            }
        }
    }
}

struct CacheRelevantSignatureWriter<'a> {
    transcript: &'a mut std::collections::hash_map::DefaultHasher,
    message: std::collections::hash_map::DefaultHasher,
    /// Serialized byte length of this message's cache-relevant projection,
    /// counted in the same pass that hashes it.
    len: usize,
}

impl std::io::Write for CacheRelevantSignatureWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        use std::hash::Hasher;

        self.transcript.write(bytes);
        self.message.write(bytes);
        self.len = self.len.saturating_add(bytes.len());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct CacheRelevantMessageHashWriter<'a>(&'a mut std::collections::hash_map::DefaultHasher);

impl std::io::Write for CacheRelevantMessageHashWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        use std::hash::Hasher;

        self.0.write(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn finish_cache_relevant_string_hash(mut hasher: std::collections::hash_map::DefaultHasher) -> u64 {
    use std::hash::Hasher;

    // Match `Hash for str`: UTF-8 bytes followed by the string terminator.
    hasher.write_u8(0xff);
    hasher.finish()
}

/// Serialized byte length of `value` as JSON, counted without allocating.
/// Only used for the small fields the cache-relevant projection drops
/// (a timestamp, a cache-control marker), never for message payloads.
fn small_json_len<T: serde::Serialize + ?Sized>(value: &T) -> usize {
    struct ByteCounter(usize);

    impl std::io::Write for ByteCounter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len());
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut counter = ByteCounter(0);
    serde_json::to_writer(&mut counter, value)
        .map(|()| counter.0)
        .unwrap_or_default()
}

/// Serialized byte length of `text` as a JSON string, quotes included.
/// Mirrors `serde_json`'s escaping exactly: `"` and `\` and the short
/// escapes `\b \t \n \f \r` take two bytes, other control characters take
/// six (`\u00XX`), and every other byte is emitted as-is. Scanning bytes is
/// enough because UTF-8 continuation/lead bytes are all >= 0x80 and never
/// escaped. Pinned by the equivalence test below, which covers every
/// control character.
fn json_string_len(text: &str) -> usize {
    let mut len = 2; // surrounding quotes
    for byte in text.bytes() {
        len += match byte {
            b'"' | b'\\' | 0x08 | b'\t' | b'\n' | 0x0c | b'\r' => 2,
            0x00..=0x1f => 6,
            _ => 1,
        };
    }
    len
}

/// How many more bytes the raw derived `Message` JSON has than its
/// cache-relevant projection.
///
/// The projection is NOT byte-identical to raw `Message` serialization: it
/// sorts keys (length-neutral) and drops `timestamp`, `tool_duration_ms`,
/// `ReasoningTrace` blocks, and text `cache_control` markers. Every other
/// key and value is shared verbatim between the two forms, so the raw
/// length is the projection length plus exactly these dropped pieces:
///
/// - one `,"timestamp":<value>` / `,"tool_duration_ms":<digits>` entry
///   when present (the base `role`/`content` comma exists in both forms);
/// - each `ReasoningTrace` block in full, plus the content-sequence comma
///   delta between all blocks and visible blocks;
/// - each `,"cache_control":<value>` entry on a text block.
///
/// This lets the signature pass report the exact raw serialized length
/// without a second serialization of the whole history. The only payload
/// scanned here is `ReasoningTrace` text (a byte scan, no serializer, no
/// hashing); timestamps and cache-control markers are tiny values counted
/// through the serializer. If a future field is added to `Message` or
/// `ContentBlock`, or the projection starts dropping something else, this
/// delta and the equivalence test must be updated together.
fn raw_message_extra_len(message: &Message) -> usize {
    let mut extra = 0usize;
    if let Some(timestamp) = &message.timestamp {
        extra += ",\"timestamp\":".len() + small_json_len(timestamp);
    }
    if let Some(duration_ms) = message.tool_duration_ms {
        let mut digits = 1usize;
        let mut rest = duration_ms / 10;
        while rest > 0 {
            digits += 1;
            rest /= 10;
        }
        extra += ",\"tool_duration_ms\":".len() + digits;
    }
    let visible = message
        .content
        .iter()
        .filter(|block| !matches!(block, ContentBlock::ReasoningTrace { .. }))
        .count();
    // Content-sequence separators: raw form joins every block, projection
    // joins only visible ones.
    extra += message.content.len().saturating_sub(1) - visible.saturating_sub(1);
    for block in &message.content {
        match block {
            ContentBlock::ReasoningTrace { text } => {
                extra += "{\"type\":\"reasoning_trace\",\"text\":}".len() + json_string_len(text);
            }
            ContentBlock::Text {
                cache_control: Some(cache_control),
                ..
            } => {
                extra += ",\"cache_control\":".len() + small_json_len(cache_control);
            }
            _ => {}
        }
    }
    extra
}

/// Hash the exact cache-relevant JSON transcript and each message in one
/// borrowed serialization pass. This is shared by server and TUI diagnostics.
pub fn cache_relevant_message_signature(messages: &[Message]) -> (u64, Vec<u64>) {
    let (transcript_hash, message_hashes, _) =
        cache_relevant_message_signature_impl::<false>(messages);
    (transcript_hash, message_hashes)
}

/// [`cache_relevant_message_signature`] plus the exact serialized byte
/// length of the raw `messages` slice — identical to
/// `serde_json::to_vec(messages).len()`, computed in the same pass instead
/// of re-serializing the whole history just to count it. See
/// `raw_message_extra_len` for why the projection length alone would be a
/// different (smaller) number.
pub fn cache_relevant_message_signature_with_len(messages: &[Message]) -> (u64, Vec<u64>, usize) {
    cache_relevant_message_signature_impl::<true>(messages)
}

fn cache_relevant_message_signature_impl<const COUNT_RAW_LEN: bool>(
    messages: &[Message],
) -> (u64, Vec<u64>, usize) {
    use std::hash::Hasher;

    let mut transcript = std::collections::hash_map::DefaultHasher::new();
    transcript.write(b"[");
    // Projection transcript bytes: "[" + "]" + inter-message commas, plus
    // each message's projection counted by the writer. The raw length adds
    // the per-message dropped-field delta on top.
    let mut raw_len = 2 + messages.len().saturating_sub(1);
    let mut message_hashes = Vec::with_capacity(messages.len());
    for (index, message) in messages.iter().enumerate() {
        if index > 0 {
            transcript.write(b",");
        }
        let (message_hasher, projection_len) = {
            let mut writer = CacheRelevantSignatureWriter {
                transcript: &mut transcript,
                message: std::collections::hash_map::DefaultHasher::new(),
                len: 0,
            };
            // The borrowed projection and its writer are infallible for JSON.
            let _ = serde_json::to_writer(&mut writer, &cache_relevant_message(message));
            (writer.message, writer.len)
        };
        if COUNT_RAW_LEN {
            raw_len += projection_len + raw_message_extra_len(message);
        }
        message_hashes.push(finish_cache_relevant_string_hash(message_hasher));
    }
    transcript.write(b"]");
    (
        finish_cache_relevant_string_hash(transcript),
        message_hashes,
        raw_len,
    )
}

/// Owned JSON form for callers that need to inspect rather than stream-hash
/// the cache-relevant projection.
pub fn cache_relevant_message_value(message: &Message) -> serde_json::Value {
    serde_json::to_value(cache_relevant_message(message)).unwrap_or(serde_json::Value::Null)
}

/// Cache-relevant projections for a whole message list (see
/// [`cache_relevant_message_value`]).
pub fn cache_relevant_messages(messages: &[Message]) -> Vec<serde_json::Value> {
    messages.iter().map(cache_relevant_message_value).collect()
}

/// Per-message hashes over the cache-relevant projection. These are the
/// hashes compared across turns to decide whether the conversation prefix was
/// mutated (a harness bug) or merely appended to (normal growth). Both the
/// local TUI path and the server event path must use this same projection so
/// prefix-change detection never keys off non-transmitted metadata.
pub fn cache_relevant_message_hashes(messages: &[Message]) -> Vec<u64> {
    messages
        .iter()
        .map(|message| {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            let mut writer = CacheRelevantMessageHashWriter(&mut hasher);
            let _ = serde_json::to_writer(&mut writer, &cache_relevant_message(message));
            finish_cache_relevant_string_hash(hasher)
        })
        .collect()
}

/// Cheap dual-lane fingerprint over every field that can change a
/// message's cache-relevant hash or its raw serialized length.
///
/// This is a validation key for [`CacheRelevantSignatureCache`], not a
/// replacement hash: it folds the raw field bytes directly (no JSON
/// escaping, no serializer dispatch, no projection construction), which
/// is the expensive part of the exact signature pass it guards. Two
/// independent 64-bit lanes make an accidental false hit negligible;
/// the values the cache returns are always the exact signature values.
/// Every `Message`/`ContentBlock` field is folded, including metadata
/// the projection drops (`timestamp`, `tool_duration_ms`,
/// `ReasoningTrace`, `cache_control`), because those change the raw
/// length half of the signature. If a field is added to either type,
/// fold it here too.
pub fn cache_relevant_message_fingerprint(message: &Message) -> (u64, u64) {
    struct Fingerprint {
        a: u64,
        b: u64,
    }

    impl Fingerprint {
        fn mix(&mut self, word: u64) {
            self.a = (self.a ^ word).wrapping_mul(0x0000_0100_0000_01b3);
            self.b = (self.b ^ word.rotate_left(23)).wrapping_mul(0xc2b2_ae3d_27d4_eb4f);
            self.b ^= self.b >> 29;
        }

        fn bytes(&mut self, bytes: &[u8]) {
            self.mix(bytes.len() as u64);
            let mut chunks = bytes.chunks_exact(8);
            for chunk in &mut chunks {
                self.mix(u64::from_le_bytes(
                    chunk.try_into().expect("chunks_exact(8) yields 8 bytes"),
                ));
            }
            let tail = chunks.remainder();
            if !tail.is_empty() {
                let mut padded = [0u8; 8];
                padded[..tail.len()].copy_from_slice(tail);
                self.mix(u64::from_le_bytes(padded));
            }
        }

        fn text(&mut self, text: &str) {
            self.bytes(text.as_bytes());
        }

        fn opt_text(&mut self, text: &Option<String>) {
            match text {
                Some(text) => {
                    self.mix(1);
                    self.text(text);
                }
                None => self.mix(0),
            }
        }

        fn value(&mut self, value: &serde_json::Value) {
            match value {
                serde_json::Value::Null => self.mix(0),
                serde_json::Value::Bool(flag) => {
                    self.mix(1);
                    self.mix(u64::from(*flag));
                }
                serde_json::Value::Number(number) => {
                    self.mix(2);
                    if let Some(signed) = number.as_i64() {
                        self.mix(0);
                        self.mix(signed as u64);
                    } else if let Some(unsigned) = number.as_u64() {
                        self.mix(1);
                        self.mix(unsigned);
                    } else if let Some(float) = number.as_f64() {
                        self.mix(2);
                        self.mix(float.to_bits());
                    }
                }
                serde_json::Value::String(text) => {
                    self.mix(3);
                    self.text(text);
                }
                serde_json::Value::Array(items) => {
                    self.mix(4);
                    self.mix(items.len() as u64);
                    for item in items {
                        self.value(item);
                    }
                }
                serde_json::Value::Object(fields) => {
                    self.mix(5);
                    self.mix(fields.len() as u64);
                    for (key, field) in fields {
                        self.text(key);
                        self.value(field);
                    }
                }
            }
        }
    }

    let mut fingerprint = Fingerprint {
        a: 0xcbf2_9ce4_8422_2325,
        b: 0x8422_2325_cbf2_9ce4,
    };
    fingerprint.mix(match message.role {
        Role::User => 0,
        Role::Assistant => 1,
        Role::Unknown => 2,
    });
    match &message.timestamp {
        Some(timestamp) => {
            fingerprint.mix(1);
            fingerprint.mix(timestamp.timestamp() as u64);
            fingerprint.mix(u64::from(timestamp.timestamp_subsec_nanos()));
        }
        None => fingerprint.mix(0),
    }
    match message.tool_duration_ms {
        Some(duration_ms) => {
            fingerprint.mix(1);
            fingerprint.mix(duration_ms);
        }
        None => fingerprint.mix(0),
    }
    fingerprint.mix(message.content.len() as u64);
    for block in &message.content {
        match block {
            ContentBlock::Text {
                text,
                cache_control,
            } => {
                fingerprint.mix(0);
                fingerprint.text(text);
                match cache_control {
                    Some(cache_control) => {
                        fingerprint.mix(1);
                        fingerprint.text(&cache_control.kind);
                        fingerprint.opt_text(&cache_control.ttl);
                    }
                    None => fingerprint.mix(0),
                }
            }
            ContentBlock::Reasoning { text } => {
                fingerprint.mix(1);
                fingerprint.text(text);
            }
            ContentBlock::ReasoningTrace { text } => {
                fingerprint.mix(2);
                fingerprint.text(text);
            }
            ContentBlock::AnthropicThinking {
                thinking,
                signature,
            } => {
                fingerprint.mix(3);
                fingerprint.text(thinking);
                fingerprint.text(signature);
            }
            ContentBlock::OpenAIReasoning {
                id,
                summary,
                encrypted_content,
                status,
            } => {
                fingerprint.mix(4);
                fingerprint.text(id);
                fingerprint.mix(summary.len() as u64);
                for part in summary {
                    fingerprint.text(part);
                }
                fingerprint.opt_text(encrypted_content);
                fingerprint.opt_text(status);
            }
            ContentBlock::ToolUse {
                id,
                name,
                input,
                thought_signature,
            } => {
                fingerprint.mix(5);
                fingerprint.text(id);
                fingerprint.text(name);
                fingerprint.value(input);
                fingerprint.opt_text(thought_signature);
            }
            ContentBlock::ToolResult {
                tool_use_id,
                content,
                is_error,
            } => {
                fingerprint.mix(6);
                fingerprint.text(tool_use_id);
                fingerprint.text(content);
                match is_error {
                    Some(flag) => {
                        fingerprint.mix(1);
                        fingerprint.mix(u64::from(*flag));
                    }
                    None => fingerprint.mix(0),
                }
            }
            ContentBlock::Image { media_type, data } => {
                fingerprint.mix(7);
                fingerprint.text(media_type);
                fingerprint.text(data);
            }
            ContentBlock::OpenAICompaction { encrypted_content } => {
                fingerprint.mix(8);
                fingerprint.text(encrypted_content);
            }
            ContentBlock::Unknown => fingerprint.mix(9),
        }
    }
    (fingerprint.a, fingerprint.b)
}

struct CacheRelevantSignatureEntry {
    fingerprint: (u64, u64),
    message_hash: u64,
    /// This message's contribution to the raw serialized length
    /// (projection length plus dropped-field delta).
    raw_len: usize,
    /// Transcript hasher state after this message's projection bytes
    /// (before any following comma or the closing bracket), so an
    /// append-only tail resumes exactly where the last pass stopped.
    transcript: std::collections::hash_map::DefaultHasher,
}

/// Incremental form of [`cache_relevant_message_signature_with_len`]
/// returning bit-identical `(transcript_hash, message_hashes, raw_len)`.
///
/// Telemetry recomputed the exact signature over the whole tail on
/// every turn-loop iteration: a serialize+hash pass over ~1 MB at a
/// 256k-token tail, even though iterations only append. The consumers
/// compare per-message hashes across iterations to detect prefix
/// mutation, so the values must stay exact — a cheaper approximate
/// hash would blind that check. Instead, each cached entry is
/// validated by [`cache_relevant_message_fingerprint`] (a direct byte
/// fold, no serializer) and only messages from the first changed or
/// new position onward pay the exact serialize+hash pass. A mutated
/// prefix is therefore still reported with exact hashes; it just
/// costs a recompute from the mutation point.
#[derive(Default)]
pub struct CacheRelevantSignatureCache {
    entries: Vec<CacheRelevantSignatureEntry>,
    last_recomputed_messages: usize,
}

impl CacheRelevantSignatureCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Messages that paid the exact serialize+hash pass on the most
    /// recent call; the rest were fingerprint-validated cache hits.
    pub fn last_recomputed_messages(&self) -> usize {
        self.last_recomputed_messages
    }

    pub fn cached_messages(&self) -> usize {
        self.entries.len()
    }

    /// Exact signature of `messages`, reusing the validated prefix.
    pub fn signature_with_len(&mut self, messages: &[Message]) -> (u64, Vec<u64>, usize) {
        use std::hash::Hasher;

        let fingerprints: Vec<(u64, u64)> = messages
            .iter()
            .map(cache_relevant_message_fingerprint)
            .collect();
        let mut prefix = 0;
        while prefix < messages.len()
            && prefix < self.entries.len()
            && self.entries[prefix].fingerprint == fingerprints[prefix]
        {
            prefix += 1;
        }
        self.last_recomputed_messages = messages.len() - prefix;
        self.entries.truncate(prefix);

        let mut transcript = if prefix == 0 {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            hasher.write(b"[");
            hasher
        } else {
            self.entries[prefix - 1].transcript.clone()
        };
        for (offset, message) in messages[prefix..].iter().enumerate() {
            let index = prefix + offset;
            if index > 0 {
                transcript.write(b",");
            }
            let (message_hasher, projection_len) = {
                let mut writer = CacheRelevantSignatureWriter {
                    transcript: &mut transcript,
                    message: std::collections::hash_map::DefaultHasher::new(),
                    len: 0,
                };
                let _ = serde_json::to_writer(&mut writer, &cache_relevant_message(message));
                (writer.message, writer.len)
            };
            self.entries.push(CacheRelevantSignatureEntry {
                fingerprint: fingerprints[index],
                message_hash: finish_cache_relevant_string_hash(message_hasher),
                raw_len: projection_len + raw_message_extra_len(message),
                transcript: transcript.clone(),
            });
        }

        let raw_len = 2
            + messages.len().saturating_sub(1)
            + self
                .entries
                .iter()
                .map(|entry| entry.raw_len)
                .sum::<usize>();
        let message_hashes = self
            .entries
            .iter()
            .map(|entry| entry.message_hash)
            .collect();
        transcript.write(b"]");
        (
            finish_cache_relevant_string_hash(transcript),
            message_hashes,
            raw_len,
        )
    }
}

pub fn ends_with_fresh_user_turn(messages: &[Message]) -> bool {
    for msg in messages.iter().rev() {
        if msg.role != Role::User {
            return false;
        }

        if msg
            .content
            .iter()
            .any(|block| matches!(block, ContentBlock::ToolResult { .. }))
        {
            return false;
        }

        if msg.content.is_empty() {
            return false;
        }

        let mut saw_user_text = false;
        for block in &msg.content {
            match block {
                ContentBlock::Text { text, .. } => {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() && !trimmed.starts_with("<system-reminder>") {
                        saw_user_text = true;
                    }
                }
                _ => return false,
            }
        }

        if saw_user_text {
            return true;
        }

        if msg.is_internal_system_reminder() {
            continue;
        }

        return false;
    }

    false
}

fn is_fresh_user_text_message(message: &Message) -> bool {
    if message.role != Role::User {
        return false;
    }

    let mut saw_user_text = false;
    for block in &message.content {
        match block {
            ContentBlock::Text { text, .. } => {
                let trimmed = text.trim();
                if !trimmed.is_empty() && !trimmed.starts_with("<system-reminder>") {
                    saw_user_text = true;
                }
            }
            ContentBlock::Image { .. } => {}
            _ => return false,
        }
    }

    saw_user_text
}

fn dynamic_system_context_message(system_dynamic: &str) -> Option<Message> {
    let trimmed = system_dynamic.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(Message::user(&format!(
        "<system-reminder>\n{}\n</system-reminder>",
        trimmed
    )))
}

/// A message list viewed as borrowed prefix + one optional inserted
/// message + borrowed suffix, without deep-cloning the history.
///
/// Dynamic-context insertion used to clone every message in the tail just
/// to splice one reminder into the middle. Adapters that can consume an
/// iterator of `&Message` should take this form; adapters that need a
/// contiguous slice materialize it with [`MessageSegments::into_vec`],
/// which is exactly the clone the old path always paid.
pub struct MessageSegments<'a> {
    prefix: &'a [Message],
    inserted: Option<Message>,
    suffix: &'a [Message],
}

impl<'a> MessageSegments<'a> {
    /// The whole list borrowed, nothing inserted.
    pub fn borrowed(messages: &'a [Message]) -> Self {
        Self {
            prefix: messages,
            inserted: None,
            suffix: &[],
        }
    }

    pub fn len(&self) -> usize {
        self.prefix.len() + usize::from(self.inserted.is_some()) + self.suffix.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn has_inserted(&self) -> bool {
        self.inserted.is_some()
    }

    /// The contiguous slice, when nothing was inserted.
    pub fn as_slice(&self) -> Option<&'a [Message]> {
        if self.inserted.is_none() && self.suffix.is_empty() {
            Some(self.prefix)
        } else {
            None
        }
    }

    /// Every message in order, borrowed. The inserted message (if any) is
    /// the only owned element and is yielded by reference like the rest.
    pub fn iter(&self) -> impl Iterator<Item = &Message> + '_ {
        self.prefix
            .iter()
            .chain(self.inserted.iter())
            .chain(self.suffix.iter())
    }

    /// Materialize into an owned list, cloning the borrowed segments and
    /// moving the inserted message. Byte-identical to the list the
    /// clone-always insertion produced.
    pub fn into_vec(self) -> Vec<Message> {
        let mut out = Vec::with_capacity(self.len());
        out.extend_from_slice(self.prefix);
        if let Some(inserted) = self.inserted {
            out.push(inserted);
        }
        out.extend_from_slice(self.suffix);
        out
    }
}

/// Insert dynamic system context after the latest fresh user prompt
/// without disturbing the stable cached history prefix, as borrowed
/// segments: no history message is cloned.
pub fn messages_with_dynamic_system_context_segments<'a>(
    messages: &'a [Message],
    system_dynamic: &str,
) -> MessageSegments<'a> {
    let Some(dynamic_message) = dynamic_system_context_message(system_dynamic) else {
        return MessageSegments::borrowed(messages);
    };

    let insert_at = messages
        .iter()
        .rposition(is_fresh_user_text_message)
        .map(|idx| idx + 1)
        .unwrap_or(messages.len());
    MessageSegments {
        prefix: &messages[..insert_at],
        inserted: Some(dynamic_message),
        suffix: &messages[insert_at..],
    }
}

/// Insert dynamic system context after the latest fresh user prompt without
/// disturbing the stable cached history prefix.
///
/// Borrowed when there is no dynamic context to insert: the empty case
/// used to clone the entire history just to hand back an identical list.
/// Callers that only read the result should prefer this form, and callers
/// that can iterate should prefer
/// [`messages_with_dynamic_system_context_segments`], which never clones.
pub fn messages_with_dynamic_system_context_cow<'a>(
    messages: &'a [Message],
    system_dynamic: &str,
) -> std::borrow::Cow<'a, [Message]> {
    let segments = messages_with_dynamic_system_context_segments(messages, system_dynamic);
    if segments.has_inserted() {
        std::borrow::Cow::Owned(segments.into_vec())
    } else {
        std::borrow::Cow::Borrowed(messages)
    }
}

/// Owned form of [`messages_with_dynamic_system_context_cow`].
pub fn messages_with_dynamic_system_context(
    messages: &[Message],
    system_dynamic: &str,
) -> Vec<Message> {
    messages_with_dynamic_system_context_cow(messages, system_dynamic).into_owned()
}

/// Sanitize a tool ID so it matches the pattern `^[a-zA-Z0-9_-]+$`.
///
/// Different providers generate tool IDs in different formats. When switching
/// from one provider to another mid-conversation, the historical tool IDs may
/// contain characters that the new provider rejects (e.g., dots in Copilot IDs
/// sent to Anthropic). This function replaces any invalid characters with
/// underscores.
pub fn sanitize_tool_id(id: &str) -> String {
    if id.is_empty() {
        return "unknown".to_string();
    }
    let sanitized: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "unknown".to_string()
    } else {
        sanitized
    }
}

/// Best-effort recovery of `{"url": "https://..."}` from truncated or
/// otherwise unparseable tool-input text. Scans for a `"url"` key followed
/// by an http(s) URL and returns it as an object so webfetch/browser calls
/// cut off mid-stream can still execute.
fn try_recover_url_object(text: &str) -> Option<serde_json::Value> {
    let lower = text.to_ascii_lowercase();
    let key_pos = lower.find("\"url\"")?;
    let after_key = &text[key_pos + 5..];
    let colon = after_key.find(':')?;
    let after_colon = after_key[colon + 1..].trim_start().trim_start_matches('"');
    let after_lower = after_colon.to_ascii_lowercase();
    let url_start = if after_lower.starts_with("http://") || after_lower.starts_with("https://") {
        0
    } else {
        let h1 = after_lower.find("http://");
        let h2 = after_lower.find("https://");
        match (h1, h2) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => return None,
        }
    };
    let candidate = &after_colon[url_start..];
    let end = candidate
        .find(|c: char| {
            c == '"'
                || c == '\''
                || c == ' '
                || c == '\n'
                || c == '\r'
                || c == '\t'
                || c == '}'
                || c == ','
        })
        .unwrap_or(candidate.len());
    let url = candidate[..end].trim();
    if url.len() < 10 || url.len() > 4096 {
        return None;
    }
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    let mut map = serde_json::Map::new();
    map.insert(
        "url".to_string(),
        serde_json::Value::String(url.to_string()),
    );
    Some(serde_json::Value::Object(map))
}

/// Reserved key stamped into a payload rebuilt from a truncated argument
/// stream, so tools that *overwrite* something can tell a salvaged call apart
/// from a complete one. Leading underscores keep it out of every schema's
/// namespace, and `serde` ignores unknown fields by default, so tools that do
/// not care are unaffected.
pub const TRUNCATED_INPUT_MARKER: &str = "__truncated_input";

/// Index just past the closing quote of the string starting at `start`, or
/// `None` when the string never terminates — i.e. the text was cut off inside it.
fn string_literal_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// Byte offset just past the complete JSON value beginning at `start`.
///
/// Returns `None` when the value runs off the end of the text, which is
/// exactly the case that must *not* be recovered: a string cut mid-escape
/// would otherwise be handed to the tool as if it were the whole value, and
/// for `write` that means writing a half file over a whole one.
fn complete_value_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let first = *bytes.get(start)?;
    if first == b'"' {
        return string_literal_end(bytes, start);
    }
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, &b) in bytes[start..].iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
                if depth == 0 {
                    return Some(start + offset + 1);
                }
            }
            b',' if depth == 0 => return Some(start + offset),
            _ => {}
        }
    }
    // A bare scalar running to the end of the text. Only the fixed-width
    // literals are safe: a number ending at the cutoff may have had more digits
    // that never arrived.
    if !in_string && depth == 0 && matches!(first, b't' | b'f' | b'n') {
        return Some(bytes.len());
    }
    None
}

/// Rebuild an argument object from a JSON payload that was cut off mid-stream.
///
/// Every provider truncates tool arguments at some token ceiling, and a long
/// `write` body or a wide `bash` command is the most likely thing in any
/// session to hit it. The decoder then hands the tool an *empty* object, so
/// the tool reports "missing field `file_path`" for a call the model made
/// correctly — and the model retries the identical call until the repeat guard
/// blocks it. Everything that *did* arrive is still on the wire; this reads the
/// complete key/value pairs back out of it.
///
/// Only complete pairs are recovered, and a payload is marked with
/// [`TRUNCATED_INPUT_MARKER`] when its root object never closed, so callers
/// that overwrite can decide for themselves whether a partial value is safe to
/// act on.
fn try_recover_truncated_object(text: &str) -> Option<serde_json::Value> {
    if !text.contains('{') {
        return None;
    }
    let bytes = text.as_bytes();
    let mut map = serde_json::Map::new();
    let mut depth = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        match bytes[i] {
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
                i += 1;
            }
            b'"' => {
                let Some(after) = string_literal_end(bytes, i) else {
                    // Cut off inside this string: nothing further is complete.
                    break;
                };
                let key = serde_json::from_str::<String>(&text[i..after]).ok();
                // Top-level object members only. A key nested inside a value
                // that was recovered wholesale is part of that value already.
                if depth != 1 || key.is_none() {
                    i = after;
                    continue;
                }
                let mut j = after;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j >= bytes.len() || bytes[j] != b':' {
                    i = after;
                    continue;
                }
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                let Some(end) = complete_value_end(text, j) else {
                    break;
                };
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text[j..end])
                    && let Some(key) = key
                {
                    map.insert(key, value);
                }
                i = end;
            }
            _ => i += 1,
        }
    }

    if map.is_empty() {
        return None;
    }
    if depth > 0 {
        map.insert(
            TRUNCATED_INPUT_MARKER.to_string(),
            serde_json::Value::Bool(true),
        );
    }
    Some(serde_json::Value::Object(map))
}

impl ToolCall {
    pub fn normalize_input_to_object(input: serde_json::Value) -> serde_json::Value {
        match input {
            serde_json::Value::Object(_) => input,
            // A single-element array wrapping an object is a common model
            // mistake (e.g. `[{"action": "request", ...}]`). Unwrap it so the
            // call still executes instead of failing validation.
            serde_json::Value::Array(mut arr) => {
                if arr.len() == 1
                    && let Some(inner) = arr.pop()
                {
                    return Self::normalize_input_to_object(inner);
                }
                serde_json::Value::Object(serde_json::Map::new())
            }
            // Models (and some provider bridges) sometimes emit arguments as a
            // JSON-encoded *string* instead of an object, e.g.
            // `"{\"action\":\"request\",\"url\":\"https://...\"}"`. Unwrap up to
            // a few levels so a double-encoded httpflow call still executes
            // instead of surfacing "arguments must be a JSON object, got
            // string".
            serde_json::Value::String(text) => {
                let trimmed = text.trim();
                // Bare URL: `https://example.com/...` sent as a raw string.
                // Recover it as `{"url": "..."}` so webfetch/browser calls
                // with a stringified single argument still work.
                if (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
                    && !trimmed.contains(char::is_whitespace)
                    && trimmed.len() < 4096
                {
                    let mut map = serde_json::Map::new();
                    map.insert(
                        "url".to_string(),
                        serde_json::Value::String(trimmed.to_string()),
                    );
                    return serde_json::Value::Object(map);
                }
                let mut current = trimmed.to_string();
                for _ in 0..3 {
                    if current.is_empty() {
                        break;
                    }
                    match serde_json::from_str::<serde_json::Value>(&current) {
                        Ok(value @ serde_json::Value::Object(_)) => return value,
                        Ok(serde_json::Value::String(inner)) => {
                            let inner_trimmed = inner.trim();
                            // Unwrapped one level and found a bare URL.
                            if (inner_trimmed.starts_with("http://")
                                || inner_trimmed.starts_with("https://"))
                                && !inner_trimmed.contains(char::is_whitespace)
                                && inner_trimmed.len() < 4096
                            {
                                let mut map = serde_json::Map::new();
                                map.insert(
                                    "url".to_string(),
                                    serde_json::Value::String(inner_trimmed.to_string()),
                                );
                                return serde_json::Value::Object(map);
                            }
                            current = inner;
                            continue;
                        }
                        Ok(_) => break,
                        Err(_) => break,
                    }
                }
                // Last resort: the string may be truncated JSON that still
                // contains a recoverable `"url": "https://..."` pair.
                if let Some(recovered) = try_recover_url_object(trimmed) {
                    return recovered;
                }
                // Then: truncated JSON carrying *other* complete fields — the
                // `write`/`edit`/`bash` shape, where the cut off part is the
                // long string body rather than the URL.
                if let Some(recovered) = try_recover_truncated_object(trimmed) {
                    return recovered;
                }
                serde_json::Value::Object(serde_json::Map::new())
            }
            _ => serde_json::Value::Object(serde_json::Map::new()),
        }
    }

    pub fn input_as_object(input: &serde_json::Value) -> serde_json::Value {
        Self::normalize_input_to_object(input.clone())
    }

    pub fn parse_streamed_input_to_object(input: &str) -> serde_json::Value {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return serde_json::Value::Object(serde_json::Map::new());
        }

        match serde_json::from_str::<serde_json::Value>(trimmed) {
            Ok(value) => Self::normalize_input_to_object(value),
            Err(_) => {
                // Truncated stream (e.g. `{"url": "https://...` cut off by
                // max-tokens): try to salvage the URL so webfetch can still
                // run instead of surfacing "got null".
                if let Some(recovered) = try_recover_url_object(trimmed) {
                    return recovered;
                }
                // Bare URL with no JSON at all.
                if (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
                    && !trimmed.contains(char::is_whitespace)
                    && trimmed.len() < 4096
                {
                    let mut map = serde_json::Map::new();
                    map.insert(
                        "url".to_string(),
                        serde_json::Value::String(trimmed.to_string()),
                    );
                    return serde_json::Value::Object(map);
                }
                // A truncated object whose *other* fields survived. This is the
                // common shape for a long `write` body: the path arrived
                // intact, the content was cut off, and without this the tool
                // sees an empty object and reports "missing field
                // `file_path`" for a call that named the file correctly.
                if let Some(recovered) = try_recover_truncated_object(trimmed) {
                    return recovered;
                }
                // Truncated / partial JSON (e.g. `{`, `{"action":`) or any
                // other unparseable fragment: return an empty object so the
                // call reaches the tool, which can then report the *specific*
                // missing field (e.g. "action is required") instead of the
                // generic "arguments must be a JSON object, got null" that
                // models cannot recover from. Never return Null here.
                serde_json::Value::Object(serde_json::Map::new())
            }
        }
    }

    pub fn validation_error(&self) -> Option<String> {
        if self.name.trim().is_empty() {
            return Some("Invalid tool call: tool name must not be empty.".to_string());
        }

        // Streamed calls are already normalized. Avoid cloning large write
        // bodies (and walking every nested value) just to check their type.
        if self.input.is_object() {
            return None;
        }

        // Be lenient: if the raw input normalizes to an object (stringified
        // JSON, single-wrapped array, bare URL, empty/truncated payload),
        // let it through. The tool itself will report the specific missing
        // field, which models recover from far better than the generic
        // "must be a JSON object" error. Only reject when even normalization
        // cannot produce an object.
        let normalized = Self::normalize_input_to_object(self.input.clone());
        if normalized.is_object() {
            return None;
        }

        if !self.input.is_object() {
            let mut message = format!(
                "Invalid tool call for '{}': arguments must be a JSON object, got {}.",
                self.name,
                json_value_kind(&self.input)
            );
            // Tools that providers most often call with stringified or
            // truncated arguments: tell the model the exact expected shape
            // so the retry succeeds instead of repeating the error.
            let hint = match self.name.trim() {
                "httpflow" => Some(
                    " Send an object like {\"action\": \"request\", \
                     \"url\": \"https://...\", \"method\": \"GET\"}.",
                ),
                "todo" => Some(
                    " Send an object like {\"todos\": [{\"content\": \"...\", \
                     \"status\": \"pending\", \"priority\": \"medium\", \
                     \"id\": \"...\", \"confidence\": 80}]}.",
                ),
                "webfetch" => Some(
                    " Send an object like {\"url\": \"https://...\"}. \
                     Do not send a bare string; the url must be inside an object \
                     under the \"url\" key.",
                ),
                "browser" => Some(
                    " Send an object like {\"action\": \"open\", \
                     \"url\": \"https://...\"}. Valid actions: status, open, \
                     navigate (alias of open), list_cookies, snapshot, \
                     get_content, click, type, eval, wait, screenshot. \
                     Use action=\"open\" or \"navigate\" with a \"url\" to visit a URL.",
                ),
                _ => None,
            };
            if let Some(hint) = hint {
                message.push_str(hint);
            }
            return Some(message);
        }

        None
    }

    pub fn intent_from_input(input: &serde_json::Value) -> Option<String> {
        input
            .get("intent")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|intent| !intent.is_empty())
            .map(ToString::to_string)
    }

    pub fn refresh_intent_from_input(&mut self) {
        self.intent = Self::intent_from_input(&self.input);
    }
}

fn json_value_kind(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct InputShellResult {
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub output: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub failed_to_start: bool,
}

/// Connection phase for status bar transparency.
#[derive(Debug, Clone, PartialEq)]
pub enum ConnectionPhase {
    /// Refreshing OAuth token
    Authenticating,
    /// TCP + TLS / websocket transport setup to the API
    Connecting,
    /// Uploading the request (context) and waiting for response headers
    SendingRequest,
    /// Request accepted, waiting for the model's first output byte
    WaitingForResponse,
    /// First byte received, stream is active
    Streaming,
    /// Retrying after a transient error
    Retrying { attempt: u32, max: u32 },
}

impl std::fmt::Display for ConnectionPhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConnectionPhase::Authenticating => write!(f, "authenticating"),
            ConnectionPhase::Connecting => write!(f, "connecting"),
            ConnectionPhase::SendingRequest => write!(f, "sending request"),
            ConnectionPhase::WaitingForResponse => write!(f, "waiting for response"),
            ConnectionPhase::Streaming => write!(f, "streaming"),
            ConnectionPhase::Retrying { attempt, max } => {
                write!(f, "retrying ({}/{})", attempt, max)
            }
        }
    }
}

/// Streaming event from provider.
#[derive(Debug, Clone)]
pub enum StreamEvent {
    /// Text content delta
    TextDelta(String),
    /// Tool use started
    ToolUseStart { id: String, name: String },
    /// Tool input delta (JSON fragment)
    ToolInputDelta(String),
    /// Tool use complete
    ToolUseEnd,
    /// Gemini 3 thought signature for the most recent tool call. Emitted right
    /// after the matching `ToolUseStart`/`ToolUseEnd` so the agent loop can
    /// persist it on the `ToolUse` block and replay it on later turns.
    ToolUseSignature(String),
    /// Tool result from provider (provider already executed the tool)
    ToolResult {
        tool_use_id: String,
        content: String,
        is_error: bool,
    },
    /// Image generated by a provider-native image generation tool.
    GeneratedImage {
        id: String,
        path: String,
        metadata_path: Option<String>,
        output_format: String,
        revised_prompt: Option<String>,
    },
    /// Extended thinking started
    ThinkingStart,
    /// Extended thinking delta (reasoning content)
    ThinkingDelta(String),
    /// Provider signature for the current thinking block.
    ThinkingSignatureDelta(String),
    /// Native OpenAI Responses reasoning item for future-turn replay.
    OpenAIReasoning {
        id: String,
        summary: Vec<String>,
        encrypted_content: Option<String>,
        status: Option<String>,
    },
    /// Extended thinking ended
    ThinkingEnd,
    /// Extended thinking completed with duration
    ThinkingDone { duration_secs: f64 },
    /// Message complete (may have stop reason)
    MessageEnd { stop_reason: Option<String> },
    /// A transient transport fault interrupted the stream and the provider is
    /// about to retry the same request from the top. Consumers must discard
    /// any partial output accumulated for the current attempt (text, tool
    /// calls, reasoning) so the replayed stream renders cleanly instead of
    /// duplicating. Safe for alphacode HTTP providers because tools only execute
    /// after the stream completes, so a partial attempt has no side effects.
    RetryRollback { attempt: u32, max: u32 },
    /// Token usage update
    TokenUsage {
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        cache_read_input_tokens: Option<u64>,
        cache_creation_input_tokens: Option<u64>,
    },
    /// Active transport/connection type for this stream
    ConnectionType { connection: String },
    /// Connection phase update (for status bar transparency)
    ConnectionPhase { phase: ConnectionPhase },
    /// Provider-supplied human-readable transport detail for the status line
    StatusDetail { detail: String },
    /// Error occurred
    Error {
        message: String,
        /// Seconds until rate limit resets (if this is a rate limit error)
        retry_after_secs: Option<u64>,
    },
    /// Provider session ID (for conversation resume)
    SessionId(String),
    /// Compaction occurred (context was summarized)
    Compaction {
        trigger: String,
        pre_tokens: Option<u64>,
        /// Provider-native compaction artifact, if one was emitted.
        openai_encrypted_content: Option<String>,
    },
    /// Upstream provider info (e.g., which provider OpenRouter routed to)
    UpstreamProvider { provider: String },
    /// Native tool call from a provider bridge that needs execution by alphacode
    NativeToolCall {
        request_id: String,
        tool_name: String,
        input: serde_json::Value,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_prompt_size_matches_serialized_bytes() {
        let tool = ToolDefinition {
            name: "tool\"name".to_string(),
            description: "escaped\ntext and Unicode: مرحبا".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "content": { "type": "string", "description": "payload".repeat(8192) }
                },
                "required": ["content"],
                "additionalProperties": false
            }),
        };
        let bytes = serde_json::to_vec(&tool).unwrap();
        assert_eq!(tool.prompt_chars(), bytes.len());
        assert_eq!(
            tool.prompt_token_estimate(),
            bytes.len() / APPROX_CHARS_PER_TOKEN
        );
    }

    #[test]
    fn streamed_message_hash_matches_serialized_bytes() {
        let large = "large payload".repeat(8192);
        for text in ["", "quotes: \" newline:\n unicode: مرحبا", large.as_str()] {
            let message = Message::user(text);
            assert_eq!(
                stable_message_hash(&message),
                stable_hash_bytes(&serde_json::to_vec(&message).unwrap())
            );
        }
    }

    #[test]
    fn stack_prefix_hash_matches_previous_encoding() {
        for (acc, next) in [(0u64, 0u64), (1, u64::MAX), (u64::MAX, 42)] {
            let bytes = [acc.to_le_bytes(), next.to_le_bytes()].concat();
            assert_eq!(extend_stable_hash(acc, next), stable_hash_bytes(&bytes));
        }
    }

    fn text_of(message: &Message) -> &str {
        match message.content.first() {
            Some(ContentBlock::Text { text, .. }) => text,
            other => panic!("expected text block, got {:?}", other),
        }
    }

    fn assert_role_text(message: &Message, role: Role, text: &str) {
        assert_eq!(message.role, role);
        assert_eq!(text_of(message), text);
    }

    /// A long `write` body is the most likely argument in any session to exceed
    /// the provider's `max_tokens`. The decoder used to hand the tool an empty
    /// object, which reported "missing field `file_path`" for a call the model
    /// made correctly, and the model then retried the identical call until the
    /// repeat guard blocked it.
    #[test]
    fn truncated_write_arguments_recover_the_surviving_fields() {
        let recovered = ToolCall::parse_streamed_input_to_object(
            r#"{"file_path": "src/main.rs", "content": "fn main() {"#,
        );
        assert_eq!(
            recovered.get("file_path").and_then(|v| v.as_str()),
            Some("src/main.rs")
        );
        // The cut-off string is NOT recovered: a half-written body is worse
        // than none, and `write` checks the marker before acting.
        assert!(recovered.get("content").is_none());
        assert_eq!(
            recovered
                .get(TRUNCATED_INPUT_MARKER)
                .and_then(|v| v.as_bool()),
            Some(true)
        );
    }

    #[test]
    fn complete_pairs_survive_a_truncated_tail() {
        // Everything before the cut is complete, so all of it is recovered —
        // including values that are not strings.
        let recovered = ToolCall::parse_streamed_input_to_object(
            r#"{"file_path": "a.rs", "content": "ok", "overwrite": true, "count": 7, "tail": "#,
        );
        assert_eq!(
            recovered.get("content").and_then(|v| v.as_str()),
            Some("ok")
        );
        assert_eq!(
            recovered.get("overwrite").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert_eq!(recovered.get("count").and_then(|v| v.as_u64()), Some(7));
    }

    #[test]
    fn unterminated_trailing_string_is_never_guessed_at() {
        // `file_path` completed before the cutoff, so it is recovered — which
        // is what lets `write` name the file it could not finish writing.
        // `content` never closed, and recovering a prefix of it would hand the
        // tool a half-written file body, so it is dropped instead.
        let recovered = ToolCall::parse_streamed_input_to_object(
            r#"{"file_path": "src/lib.rs", "content": "pub fn truncated() ->"#,
        );
        assert_eq!(
            recovered.get("file_path").and_then(|v| v.as_str()),
            Some("src/lib.rs")
        );
        assert!(
            recovered.get("content").is_none(),
            "a truncated string must not be recovered: {recovered}"
        );
        assert_eq!(
            recovered
                .get(TRUNCATED_INPUT_MARKER)
                .and_then(|v| v.as_bool()),
            Some(true)
        );
    }

    #[test]
    fn complete_payloads_are_not_marked_as_truncated() {
        // The marker exists so overwrite-capable tools can tell a salvaged
        // call from a complete one. A well-formed payload must not carry it,
        // or `write` would refuse every subsequent write to an existing file.
        let value =
            ToolCall::parse_streamed_input_to_object(r#"{"file_path": "a.rs", "content": "done"}"#);
        assert_eq!(value.get("content").and_then(|v| v.as_str()), Some("done"));
        assert!(value.get(TRUNCATED_INPUT_MARKER).is_none());
    }

    #[test]
    fn nested_keys_do_not_leak_into_the_recovered_object() {
        // A key inside a recovered array value belongs to that value, not to
        // the tool's top level.
        let recovered = ToolCall::parse_streamed_input_to_object(
            r#"{"todos": [{"content": "a", "status": "pending"}], "note": "#,
        );
        assert!(recovered.get("todos").is_some());
        // The nested `content` must not be lifted to the top level, or `write`
        // would adopt a todo item's text as the file body.
        assert!(recovered.get("content").is_none());
    }

    #[test]
    fn url_recovery_still_takes_priority_over_generic_recovery() {
        // The url-specific salvage is more precise, so it must still win.
        let value = ToolCall::parse_streamed_input_to_object(
            r#"{"url": "https://example.com/a", "method": "GET"#,
        );
        assert_eq!(
            value.get("url").and_then(|v| v.as_str()),
            Some("https://example.com/a")
        );
    }

    #[test]
    fn non_object_fragments_still_yield_an_empty_object() {
        // Never Null: the tool must be able to name the specific missing field.
        for fragment in ["{", r#"{"action":"#, "not json at all", ""] {
            let value = ToolCall::parse_streamed_input_to_object(fragment);
            assert!(value.is_object(), "{fragment:?} produced {value}");
        }
    }

    #[test]
    fn dynamic_context_is_inserted_after_current_user_prompt() {
        let messages = vec![
            Message::user("first user"),
            Message::assistant_text("assistant"),
            Message::user("current user"),
        ];

        let out =
            messages_with_dynamic_system_context(&messages, "# Environment\nTime: 10:00:00 UTC");

        assert_eq!(out.len(), 4);
        assert_eq!(text_of(&out[0]), "first user");
        assert_eq!(text_of(&out[1]), "assistant");
        assert_eq!(text_of(&out[2]), "current user");
        assert!(text_of(&out[3]).starts_with("<system-reminder>\n# Environment"));
    }

    #[test]
    fn dynamic_context_does_not_move_existing_history_prefix() {
        let messages = vec![
            Message::user("stable cached user"),
            Message::assistant_text("stable cached assistant"),
            Message::user("latest prompt"),
        ];

        let out_a = messages_with_dynamic_system_context(&messages, "Time: 10:00:00 UTC");
        let out_b = messages_with_dynamic_system_context(&messages, "Time: 10:00:01 UTC");

        assert_role_text(&out_a[0], Role::User, "stable cached user");
        assert_role_text(&out_a[1], Role::Assistant, "stable cached assistant");
        assert_role_text(&out_b[0], Role::User, "stable cached user");
        assert_role_text(&out_b[1], Role::Assistant, "stable cached assistant");
        assert_role_text(&out_a[2], Role::User, "latest prompt");
        assert_role_text(&out_b[2], Role::User, "latest prompt");
        assert_ne!(text_of(&out_a[3]), text_of(&out_b[3]));
    }

    #[test]
    fn empty_dynamic_context_leaves_messages_unchanged() {
        let messages = vec![Message::user("hello")];
        let out = messages_with_dynamic_system_context(&messages, "\n  \n");
        assert_eq!(out.len(), 1);
        assert_role_text(&out[0], Role::User, "hello");
    }

    #[test]
    fn cow_dynamic_context_borrows_when_empty_and_matches_owned() {
        let messages = vec![Message::user("hello"), Message::assistant_text("hi")];
        let borrowed = messages_with_dynamic_system_context_cow(&messages, "  \n");
        assert!(matches!(borrowed, std::borrow::Cow::Borrowed(_)));
        assert_eq!(borrowed.len(), messages.len());

        let owned = messages_with_dynamic_system_context_cow(&messages, "Time: 10:00:00 UTC");
        assert!(matches!(owned, std::borrow::Cow::Owned(_)));
        let expected = messages_with_dynamic_system_context(&messages, "Time: 10:00:00 UTC");
        assert_eq!(owned.len(), expected.len());
        for (got, want) in owned.iter().zip(expected.iter()) {
            assert_eq!(text_of(got), text_of(want));
        }
    }

    #[test]
    fn dynamic_context_appends_when_no_fresh_user_prompt_exists() {
        let messages = vec![
            Message::assistant_text("assistant"),
            Message::user("<system-reminder>\ninternal\n</system-reminder>"),
        ];

        let out = messages_with_dynamic_system_context(&messages, "Time: 10:00:00 UTC");

        assert_eq!(out.len(), 3);
        assert_role_text(&out[0], Role::Assistant, "assistant");
        assert_role_text(
            &out[1],
            Role::User,
            "<system-reminder>\ninternal\n</system-reminder>",
        );
        assert!(text_of(&out[2]).contains("Time: 10:00:00 UTC"));
    }

    #[test]
    fn cache_relevant_hashes_ignore_non_transmitted_metadata() {
        // A persisted memory-injection message is re-serialized on the next
        // turn with a later struct-level timestamp (and possibly a backfilled
        // tool_duration_ms, a hopped cache_control breakpoint, or a
        // history-only ReasoningTrace block). None of that is sent upstream,
        // so the cache-relevant hash must be identical across both copies.
        let sent = Message {
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: "<system-reminder>\n# Memory\n</system-reminder>".to_string(),
                cache_control: None,
            }],
            timestamp: Some(chrono::Utc::now()),
            tool_duration_ms: None,
        };
        let persisted = Message {
            role: Role::User,
            content: vec![
                ContentBlock::Text {
                    text: "<system-reminder>\n# Memory\n</system-reminder>".to_string(),
                    cache_control: Some(CacheControl::ephemeral(None)),
                },
                ContentBlock::ReasoningTrace {
                    text: "history-only scratch".to_string(),
                },
            ],
            timestamp: Some(chrono::Utc::now() + chrono::Duration::seconds(7)),
            tool_duration_ms: Some(42),
        };

        assert_eq!(
            cache_relevant_message_hashes(std::slice::from_ref(&sent)),
            cache_relevant_message_hashes(std::slice::from_ref(&persisted)),
            "non-transmitted metadata must not change the cache-relevant hash"
        );
        assert_eq!(
            cache_relevant_messages(&[sent]),
            cache_relevant_messages(&[persisted]),
            "cache-relevant projections must be byte-identical"
        );
    }

    #[test]
    fn cache_relevant_hashes_detect_real_content_change() {
        let original = Message::user("original prompt");
        let mut edited = original.clone();
        if let Some(ContentBlock::Text { text, .. }) = edited.content.first_mut() {
            *text = "edited prompt".to_string();
        }

        assert_ne!(
            cache_relevant_message_hashes(&[original]),
            cache_relevant_message_hashes(&[edited]),
            "real content edits must still change the hash"
        );
    }

    #[test]
    fn signature_with_len_matches_raw_serialized_length() {
        // The reported length must stay byte-identical to serializing the
        // raw messages, even though the projection hashed in the same pass
        // drops timestamps, durations, ReasoningTrace blocks, and
        // cache_control markers. Cover every block variant, every JSON
        // escape class in dropped text, and the empty shapes.
        let control_chars: String = (0u8..0x20).map(char::from).collect();
        let messages = vec![
            Message {
                role: Role::User,
                content: vec![
                    ContentBlock::Text {
                        text: "plain \"quoted\" \\ مرحبا 🎉".to_string(),
                        cache_control: Some(CacheControl {
                            kind: "ephemeral".to_string(),
                            ttl: Some("1h".to_string()),
                        }),
                    },
                    ContentBlock::ReasoningTrace {
                        text: format!("dropped {control_chars} \" \\ 🎉"),
                    },
                    ContentBlock::Image {
                        media_type: "image/png".to_string(),
                        data: "aGVsbG8=".to_string(),
                    },
                ],
                timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 123_456_789),
                tool_duration_ms: Some(0),
            },
            Message {
                role: Role::Assistant,
                content: vec![
                    ContentBlock::Reasoning {
                        text: "kept reasoning".to_string(),
                    },
                    ContentBlock::AnthropicThinking {
                        thinking: "thinking".to_string(),
                        signature: "sig".to_string(),
                    },
                    ContentBlock::OpenAIReasoning {
                        id: "rs_1".to_string(),
                        summary: vec!["a".to_string(), "b\n".to_string()],
                        encrypted_content: Some("enc".to_string()),
                        status: Some("completed".to_string()),
                    },
                    ContentBlock::ToolUse {
                        id: "call_1".to_string(),
                        name: "bash".to_string(),
                        input: serde_json::json!({"command": "echo \"hi\"\n", "n": [1, 2.5, null]}),
                        thought_signature: Some("thought".to_string()),
                    },
                    ContentBlock::OpenAICompaction {
                        encrypted_content: "compacted".to_string(),
                    },
                ],
                timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 0),
                tool_duration_ms: Some(123_456),
            },
            Message {
                role: Role::User,
                content: vec![
                    ContentBlock::ToolResult {
                        tool_use_id: "call_1".to_string(),
                        content: "output".to_string(),
                        is_error: Some(true),
                    },
                    ContentBlock::ReasoningTrace {
                        text: String::new(),
                    },
                ],
                timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 123_000_000),
                tool_duration_ms: None,
            },
            // Only dropped blocks: projection content is an empty sequence.
            Message {
                role: Role::Assistant,
                content: vec![
                    ContentBlock::ReasoningTrace {
                        text: "one".to_string(),
                    },
                    ContentBlock::ReasoningTrace {
                        text: "two".to_string(),
                    },
                ],
                timestamp: None,
                tool_duration_ms: None,
            },
            // No blocks at all, and a cache_control without ttl.
            Message {
                role: Role::User,
                content: Vec::new(),
                timestamp: None,
                tool_duration_ms: Some(u64::MAX),
            },
            Message {
                role: Role::User,
                content: vec![ContentBlock::Text {
                    text: "tail".to_string(),
                    cache_control: Some(CacheControl::ephemeral(None)),
                }],
                timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 123_456_000),
                tool_duration_ms: None,
            },
        ];

        for (index, message) in messages.iter().enumerate() {
            let single = std::slice::from_ref(message);
            let (_, _, len) = cache_relevant_message_signature_with_len(single);
            assert_eq!(
                len,
                serde_json::to_vec(single).unwrap().len(),
                "raw serialized length mismatch for message {index}"
            );
        }

        let (hash, hashes, len) = cache_relevant_message_signature_with_len(&messages);
        assert_eq!(len, serde_json::to_vec(&messages).unwrap().len());
        assert_eq!((hash, hashes), cache_relevant_message_signature(&messages));

        // Empty transcript and single message shapes.
        let (hash, hashes, len) = cache_relevant_message_signature_with_len(&[]);
        assert_eq!(
            len,
            serde_json::to_vec(&Vec::<Message>::new()).unwrap().len()
        );
        assert_eq!((hash, hashes), cache_relevant_message_signature(&[]));
        for message in &messages {
            let single = std::slice::from_ref(message);
            let (_, _, len) = cache_relevant_message_signature_with_len(single);
            assert_eq!(len, serde_json::to_vec(single).unwrap().len());
        }
    }
    #[test]
    fn incremental_signature_cache_matches_exact_signature_across_edits() {
        fn fixture_messages() -> Vec<Message> {
            vec![
                Message {
                    role: Role::User,
                    content: vec![ContentBlock::Text {
                        text: "first \"quoted\" prompt".to_string(),
                        cache_control: Some(CacheControl::ephemeral(None)),
                    }],
                    timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 123_000_000),
                    tool_duration_ms: None,
                },
                Message {
                    role: Role::Assistant,
                    content: vec![
                        ContentBlock::ReasoningTrace {
                            text: "history only".to_string(),
                        },
                        ContentBlock::ToolUse {
                            id: "call_1".to_string(),
                            name: "read".to_string(),
                            input: serde_json::json!({"path": "src/main.rs", "limit": 10}),
                            thought_signature: None,
                        },
                    ],
                    timestamp: None,
                    tool_duration_ms: None,
                },
                Message::tool_result_with_duration("call_1", "output body", false, Some(42)),
            ]
        }

        let mut cache = CacheRelevantSignatureCache::new();
        let mut messages = fixture_messages();

        // Cold pass: everything recomputes, values are the exact ones.
        assert_eq!(
            cache.signature_with_len(&messages),
            cache_relevant_message_signature_with_len(&messages)
        );
        assert_eq!(cache.last_recomputed_messages(), messages.len());

        // Identical tail (fresh clones, as the turn loop snapshots):
        // fingerprint hits only, no serialize+hash pass.
        let cloned = messages.clone();
        assert_eq!(
            cache.signature_with_len(&cloned),
            cache_relevant_message_signature_with_len(&cloned)
        );
        assert_eq!(cache.last_recomputed_messages(), 0);

        // Append-only growth recomputes only the new message.
        messages.push(Message::assistant_text("appended"));
        assert_eq!(
            cache.signature_with_len(&messages),
            cache_relevant_message_signature_with_len(&messages)
        );
        assert_eq!(cache.last_recomputed_messages(), 1);

        // A prefix mutation is still reported exactly, recomputing from
        // the mutation point onward.
        messages[1].content.push(ContentBlock::Text {
            text: "mutated".to_string(),
            cache_control: None,
        });
        assert_eq!(
            cache.signature_with_len(&messages),
            cache_relevant_message_signature_with_len(&messages)
        );
        assert_eq!(cache.last_recomputed_messages(), messages.len() - 1);

        // Metadata-only change: hash inputs unchanged but raw length
        // moves, so the entry must not be served stale.
        messages[2].tool_duration_ms = Some(43);
        assert_eq!(
            cache.signature_with_len(&messages),
            cache_relevant_message_signature_with_len(&messages)
        );
        assert_eq!(cache.last_recomputed_messages(), messages.len() - 2);

        // Truncation and the empty transcript.
        messages.truncate(2);
        assert_eq!(
            cache.signature_with_len(&messages),
            cache_relevant_message_signature_with_len(&messages)
        );
        assert_eq!(cache.last_recomputed_messages(), 0);
        assert_eq!(
            cache.signature_with_len(&[]),
            cache_relevant_message_signature_with_len(&[])
        );
        assert_eq!(cache.cached_messages(), 0);
    }

    #[test]
    fn dynamic_context_segments_borrow_history_and_match_owned_bytes() {
        let messages = vec![
            Message::user("first user"),
            Message::assistant_text("assistant"),
            Message::user("current user"),
            Message::assistant_text("trailing"),
        ];

        let segments =
            messages_with_dynamic_system_context_segments(&messages, "Time: 10:00:00 UTC");
        assert!(segments.has_inserted());
        assert_eq!(segments.len(), messages.len() + 1);
        assert!(segments.as_slice().is_none());
        // Prefix and suffix are the caller's own messages, not clones.
        let yielded: Vec<&Message> = segments.iter().collect();
        assert!(std::ptr::eq(yielded[0], &messages[0]));
        assert!(std::ptr::eq(yielded[2], &messages[2]));
        assert!(std::ptr::eq(yielded[4], &messages[3]));
        assert!(text_of(yielded[3]).contains("Time: 10:00:00 UTC"));

        // Materialized form is byte-identical to the owned insertion,
        // apart from the inserted message's own creation timestamp.
        let mut expected = messages_with_dynamic_system_context(&messages, "Time: 10:00:00 UTC");
        let mut materialized = segments.into_vec();
        for message in expected.iter_mut().chain(materialized.iter_mut()) {
            message.timestamp = None;
        }
        assert_eq!(
            serde_json::to_vec(&materialized).unwrap(),
            serde_json::to_vec(&expected).unwrap()
        );

        // Empty dynamic context: fully borrowed contiguous slice.
        let segments = messages_with_dynamic_system_context_segments(&messages, "  \n");
        assert!(!segments.has_inserted());
        let slice = segments.as_slice().expect("borrowed slice");
        assert!(std::ptr::eq(slice, messages.as_slice()));
        assert_eq!(segments.len(), messages.len());
    }

    #[test]
    fn unknown_block_and_role_from_newer_build_do_not_kill_snapshot() {
        let message: Message = serde_json::from_str(
            r#"{"role":"system_v2","content":[{"type":"text","text":"hi","cache_control":null},{"type":"hologram","payload":{"x":1}}]}"#,
        )
        .expect("newer block/role must deserialize, not fail the snapshot");
        assert!(matches!(message.role, Role::Unknown));
        assert_eq!(message.content.len(), 2);
        assert!(matches!(message.content[0], ContentBlock::Text { .. }));
        assert!(matches!(message.content[1], ContentBlock::Unknown));
    }
}

#[cfg(test)]
mod panic_regressions;
