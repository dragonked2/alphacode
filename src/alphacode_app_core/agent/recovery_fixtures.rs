//! Recorded interruption sequences shared by the two turn-loop tests.
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone)]
pub(crate) struct FixtureProvider {
    pub(crate) calls: Arc<AtomicUsize>,
    pub(crate) partial: String,
    pub(crate) error: String,
    tool_stream_end: Option<String>,
}

pub(crate) fn fixtures() -> Vec<serde_json::Value> {
    serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/turn_recovery.json"
    )))
    .unwrap()
}

impl FixtureProvider {
    pub(crate) fn new(case: &serde_json::Value) -> Self {
        Self {
            calls: Arc::new(AtomicUsize::new(0)),
            partial: case["partial"].as_str().unwrap().into(),
            error: case["error"].as_str().unwrap().into(),
            tool_stream_end: case["tool_stream_end"].as_str().map(str::to_owned),
        }
    }
}

#[async_trait::async_trait]
impl Provider for FixtureProvider {
    async fn complete(
        &self,
        messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<crate::provider::EventStream> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            if self.partial.is_empty() && self.tool_stream_end.is_none() {
                anyhow::bail!("{}\n\"retry_after_seconds\":1", self.error);
            }
            let mut events = Vec::new();
            if !self.partial.is_empty() {
                events.push(Ok(StreamEvent::TextDelta(self.partial.clone())));
            }
            if let Some(tail) = &self.tool_stream_end {
                if tail == "reasoning" {
                    events.push(Ok(StreamEvent::ThinkingDelta(
                        ")<arg_key>command\">\necho fixture\n</rfl:parameter>|".into(),
                    )));
                    events.push(Ok(StreamEvent::MessageEnd {
                        stop_reason: Some("stop".into()),
                    }));
                    return Ok(Box::pin(tokio_stream::iter(events)));
                }
                events.push(Ok(StreamEvent::ToolUseStart {
                    id: "unfinished-fixture-call".into(),
                    name: "write".into(),
                }));
                events.push(Ok(StreamEvent::ToolInputDelta(
                    r#"{"file_path":"fixture.txt","content":"cut off"#.into(),
                )));
                events.push(Ok(if tail == "tool" {
                    StreamEvent::ToolUseEnd
                } else {
                    StreamEvent::MessageEnd { stop_reason: None }
                }));
            } else if self.error.contains("connection reset") {
                events.push(Ok(StreamEvent::ToolUseStart {
                    id: "unfinished-fixture-call".into(),
                    name: "write".into(),
                }));
                events.push(Ok(StreamEvent::ToolInputDelta("{".into())));
                events.push(Err(anyhow::anyhow!(
                    "{}\n\"retry_after_seconds\":1",
                    self.error
                )));
            } else {
                events.push(Ok(StreamEvent::Error {
                    message: self.error.clone(),
                    retry_after_secs: Some(1),
                }));
            }
            return Ok(Box::pin(tokio_stream::iter(events)));
        }
        if !self.partial.is_empty() {
            assert_eq!(
                messages
                    .iter()
                    .flat_map(|m| &m.content)
                    .filter(|block| {
                        matches!(block, ContentBlock::Text { text, .. } if text == &self.partial)
                    })
                    .count(),
                1,
                "partial history must be committed exactly once"
            );
        }
        assert!(
            !messages.iter().flat_map(|m| &m.content).any(|block| {
                matches!(block, ContentBlock::ToolUse { id, .. } if id == "unfinished-fixture-call")
            }),
            "an incomplete call must never enter provider history"
        );
        if self.tool_stream_end.is_some() {
            assert_eq!(
                messages
                    .iter()
                    .flat_map(|message| &message.content)
                    .filter(|block| {
                        matches!(block, ContentBlock::Text { text, .. }
                    if text.contains("Reissue the needed call with a complete JSON object"))
                    })
                    .count(),
                1,
                "a malformed call needs exactly one corrective cue on retry"
            );
        }
        Ok(Box::pin(tokio_stream::iter([
            Ok(StreamEvent::TextDelta("Recovered fixture response".into())),
            Ok(StreamEvent::MessageEnd {
                stop_reason: Some("stop".into()),
            }),
        ])))
    }
    fn name(&self) -> &str {
        "recovery-fixture"
    }
    fn model(&self) -> String {
        "recovery-fixture".into()
    }
    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}
