use super::*;
use crate::{terminal_eprintln as eprintln, terminal_println as println};

const LOCAL_ADAPTIVE_CONTEXT_LIMIT: usize = 32_768;
const HOSTED_ADAPTIVE_CONTEXT_LIMIT: usize = 8_192;

/// Cap on the per-turn todo-state snapshots kept for rewind rollback. One
/// entry is recorded per turn, so this bounds the history to the last 256
/// turns of the session.
const MAX_TODO_STATE_HISTORY: usize = 256;

pub(super) struct CompactToolSnapshot {
    definitions: Vec<ToolDefinition>,
    token_estimates: Vec<usize>,
}

fn strip_schema_annotations(schema: &mut serde_json::Value) {
    match schema {
        serde_json::Value::Object(object) => {
            object.remove("description");
            object.remove("title");
            object.remove("examples");
            // Walk schema locations only. Property names and literal values
            // may themselves be named description/title/examples; deleting
            // those changes the tool's contract rather than its annotations.
            for (keyword, value) in object.iter_mut() {
                match keyword.as_str() {
                    "properties" | "patternProperties" | "$defs" | "definitions"
                    | "dependentSchemas" => {
                        if let Some(schemas) = value.as_object_mut() {
                            for schema in schemas.values_mut() {
                                strip_schema_annotations(schema);
                            }
                        }
                    }
                    "items"
                    | "prefixItems"
                    | "additionalItems"
                    | "additionalProperties"
                    | "unevaluatedProperties"
                    | "unevaluatedItems"
                    | "contains"
                    | "propertyNames"
                    | "allOf"
                    | "anyOf"
                    | "oneOf"
                    | "not"
                    | "if"
                    | "then"
                    | "else" => {
                        strip_schema_annotations(value);
                    }
                    _ => {}
                }
            }
        }
        serde_json::Value::Array(items) => {
            for value in items {
                strip_schema_annotations(value);
            }
        }
        _ => {}
    }
}

pub(super) fn compact_tool_definition(tool: &ToolDefinition) -> ToolDefinition {
    let description = tool.description.trim();
    let first_paragraph = description.split("\n\n").next().unwrap_or(description);
    let mut end = first_paragraph.len().min(480);
    while !first_paragraph.is_char_boundary(end) {
        end -= 1;
    }
    let truncated = end < first_paragraph.len();
    let mut compact = ToolDefinition {
        name: tool.name.clone(),
        description: first_paragraph[..end].trim().to_string(),
        input_schema: tool.input_schema.clone(),
    };
    if truncated {
        compact.description.push('…');
    }
    strip_schema_annotations(&mut compact.input_schema);
    compact
}

fn compact_tool_snapshot(tools: &[ToolDefinition]) -> CompactToolSnapshot {
    let definitions: Vec<_> = tools.iter().map(compact_tool_definition).collect();
    let token_estimates = definitions
        .iter()
        .map(ToolDefinition::prompt_token_estimate)
        .collect();
    CompactToolSnapshot {
        definitions,
        token_estimates,
    }
}

fn tool_terms(text: &str) -> std::collections::HashSet<String> {
    const STOP_WORDS: &[&str] = &[
        "a",
        "about",
        "after",
        "all",
        "also",
        "an",
        "and",
        "any",
        "are",
        "as",
        "at",
        "be",
        "before",
        "but",
        "by",
        "can",
        "could",
        "do",
        "for",
        "from",
        "get",
        "give",
        "help",
        "how",
        "i",
        "in",
        "into",
        "is",
        "it",
        "me",
        "my",
        "of",
        "on",
        "or",
        "please",
        "should",
        "some",
        "that",
        "the",
        "their",
        "them",
        "there",
        "this",
        "to",
        "use",
        "using",
        "want",
        "we",
        "what",
        "when",
        "where",
        "which",
        "with",
        "would",
        "you",
        "your",
        "alphacode",
        "tool",
        "tools",
    ];
    text.split(|character: char| !character.is_ascii_alphanumeric())
        .filter_map(|word| {
            let word = word.to_ascii_lowercase();
            (word.len() > 2 && !STOP_WORDS.contains(&word.as_str())).then_some(word)
        })
        .collect()
}

fn local_tool_relevance(
    tool: &ToolDefinition,
    query_lower: &str,
    terms: &std::collections::HashSet<String>,
) -> i32 {
    let mut score = 0;
    let name_matches_query = if tool.name.is_ascii() {
        ascii_contains_ignore_case(query_lower, &tool.name)
    } else {
        query_lower.contains(&tool.name.to_ascii_lowercase())
    };
    if name_matches_query {
        score += 100;
    }
    for term in terms {
        if tool
            .name
            .split(|character: char| !character.is_ascii_alphanumeric())
            .any(|part| part.eq_ignore_ascii_case(term))
        {
            score += 12;
        } else if ascii_contains_ignore_case(&tool.description, term) {
            score += 3;
        }
    }
    if matches!(
        tool.name.as_str(),
        "bash"
            | "read"
            | "write"
            | "edit"
            | "multiedit"
            | "apply_patch"
            | "patch"
            | "alphagrep"
            | "grep"
            | "glob"
            | "ls"
    ) {
        score += 1;
    }
    score
}

/// Search for an ASCII token without allocating a lowercase copy of a long
/// description. ASCII-insensitive comparison preserves the old
/// `to_ascii_lowercase().contains()` behavior for the ASCII terms we extract.
fn ascii_contains_ignore_case(haystack: &str, needle: &str) -> bool {
    let needle = needle.as_bytes();
    if needle.is_empty() {
        return true;
    }
    let haystack = haystack.as_bytes();
    let first = needle[0].to_ascii_lowercase();
    let alternate = needle[0].to_ascii_uppercase();
    let mut offset = 0usize;
    while offset + needle.len() <= haystack.len() {
        let Some(relative) = memchr::memchr2(first, alternate, &haystack[offset..]) else {
            return false;
        };
        let start = offset + relative;
        if start + needle.len() <= haystack.len()
            && haystack[start..start + needle.len()].eq_ignore_ascii_case(needle)
        {
            return true;
        }
        offset = start + 1;
    }
    false
}

#[cfg(test)]
pub(super) fn context_adaptive_tools(
    tools: &[ToolDefinition],
    query: &str,
    context_window: usize,
) -> Vec<ToolDefinition> {
    if crate::prompt::looks_like_trivial_chat(query) {
        return Vec::new();
    }
    let compact_tools = compact_tool_snapshot(tools);
    context_adaptive_tools_from_compact(tools, &compact_tools, query, context_window)
}

fn context_adaptive_tools_from_compact(
    tools: &[ToolDefinition],
    compact_tools: &CompactToolSnapshot,
    query: &str,
    context_window: usize,
) -> Vec<ToolDefinition> {
    if crate::prompt::looks_like_trivial_chat(query) {
        return Vec::new();
    }

    // At 4K this reserves roughly 1K tokens for schemas, leaving room for a
    // compact system prompt, recent conversation and a bounded completion.
    let budget = (context_window / 4).clamp(512, 8_192);
    let terms = tool_terms(query);
    let query_lower = query.to_ascii_lowercase();
    let mut candidates: Vec<(i32, usize, &ToolDefinition, &ToolDefinition)> = tools
        .iter()
        .zip(&compact_tools.definitions)
        .enumerate()
        .filter_map(|(index, (tool, compact))| {
            let score = local_tool_relevance(tool, &query_lower, &terms);
            if score <= 0 {
                return None;
            }
            let cost = compact_tools.token_estimates[index];
            Some((score, cost, tool, compact))
        })
        .collect();
    candidates.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| left.1.cmp(&right.1))
            .then_with(|| left.2.name.cmp(&right.2.name))
    });

    let mut selected = Vec::with_capacity(16);
    let mut used_tokens = 0usize;
    for (_, cost, _, compact) in candidates {
        if selected.len() >= 16 || used_tokens.saturating_add(cost) > budget {
            continue;
        }
        used_tokens += cost;
        selected.push(compact.clone());
    }

    // Keep at least one useful tool available for non-trivial work, even when
    // every schema is larger than the initial quarter-window budget.
    if selected.is_empty()
        && let Some((_, _, cheapest)) = tools
            .iter()
            .zip(&compact_tools.definitions)
            .enumerate()
            .map(|(index, (tool, compact))| {
                (
                    compact_tools.token_estimates[index],
                    tool.name.as_str(),
                    compact,
                )
            })
            .min_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(right.1)))
    {
        selected.push(cheapest.clone());
    }
    selected.sort_by(|left, right| left.name.cmp(&right.name));
    selected
}

/// Canonical advertised-tool order: by name. The locked snapshot and any
/// same-request inclusions (hunt/browser/desktop/swarm schemas appended by
/// capability awareness) must serialize in the same order for the same set,
/// or the provider prompt-cache prefix breaks between turns that differ
/// only in which path surfaced a tool.
pub(super) fn sort_tool_definitions(tools: &mut [ToolDefinition]) {
    tools.sort_by(|left, right| left.name.cmp(&right.name));
}

fn tool_definitions_are_sorted(tools: &[ToolDefinition]) -> bool {
    tools.windows(2).all(|pair| pair[0].name <= pair[1].name)
}

/// Copy the shared tool definitions only if this session can no longer use
/// one, and canonicalize the final order after all same-request inclusions.
/// `available_names` must stay sorted: availability is a binary search.
pub(super) fn retain_available_tool_definitions(
    tools: &mut Arc<Vec<ToolDefinition>>,
    available_names: &[String],
) {
    let is_available = |tool: &ToolDefinition| available_names.binary_search(&tool.name).is_ok();
    if !tools.iter().all(is_available) {
        Arc::make_mut(tools).retain(is_available);
    }
    if !tool_definitions_are_sorted(tools) {
        sort_tool_definitions(Arc::make_mut(tools).as_mut_slice());
    }
}

/// Whether this turn is a trivial greeting with no tool continuation
/// pending: the latest user text is a single trivial-chat part (the same
/// condition that selects the Minimal prompt tier) and no tool use/result
/// follows it. Such a turn advertises zero tools and skips the capability
/// brief; selection is per-turn, so a follow-up real request naturally
/// restores the full set and the locked snapshot is never poisoned with
/// an empty list.
pub(super) fn trivial_chat_without_tool_continuation(messages: &[StoredMessage]) -> bool {
    for (index, stored) in messages.iter().enumerate().rev() {
        if stored.role != Role::User {
            continue;
        }
        let mut parts = stored.content.iter().filter_map(|block| match block {
            ContentBlock::Text { text, .. } if !text.is_empty() => Some(text.as_str()),
            _ => None,
        });
        let Some(first) = parts.next() else {
            continue;
        };
        if parts.next().is_some() || !crate::prompt::looks_like_trivial_chat(first) {
            return false;
        }
        // A tool use/result at or after the greeting means work is being
        // continued, not greeted; keep the tools for that request.
        return !messages[index..].iter().any(|message| {
            message.content.iter().any(|block| {
                matches!(
                    block,
                    ContentBlock::ToolUse { .. } | ContentBlock::ToolResult { .. }
                )
            })
        });
    }
    false
}

/// Watermark over `observed_node_stack`, which rescans the last 24
/// messages. Between iterations the history only grows, and a pair that
/// was inside the previous 24-message window and is still inside the new
/// one was already checked — so new evidence can only arrive via a tool
/// result appended since the last check, paired with an `httpflow` /
/// `ctf_web_recon` call we have seen. Track those call ids and only run
/// the full scan when an appended result could match one; the full scan
/// still decides (window, error and size rules unchanged), so the result
/// is identical. Callers reset on compaction, which rewrites history.
#[derive(Default)]
pub(super) struct ObservedNodeStackScan {
    scanned_len: usize,
    primed: bool,
    pending_call_ids: HashSet<String>,
}

impl ObservedNodeStackScan {
    pub(super) fn reset(&mut self) {
        self.scanned_len = 0;
        self.primed = false;
        self.pending_call_ids.clear();
    }

    pub(super) fn check(&mut self, messages: &[StoredMessage]) -> bool {
        if !self.primed || messages.len() < self.scanned_len {
            // First check (or history shrank): full scan, then remember
            // the probe calls inside its window that a later result
            // could still pair with.
            let observed = super::prompting::observed_node_stack(messages);
            self.pending_call_ids.clear();
            for message in &messages[messages.len().saturating_sub(24)..] {
                self.record_probe_calls(message);
            }
            self.scanned_len = messages.len();
            self.primed = true;
            return observed;
        }
        let mut appended_result_may_match = false;
        for message in &messages[self.scanned_len..] {
            for block in &message.content {
                match block {
                    ContentBlock::ToolUse { id, name, .. }
                        if matches!(name.as_str(), "httpflow" | "ctf_web_recon") =>
                    {
                        self.pending_call_ids.insert(id.clone());
                    }
                    ContentBlock::ToolResult { tool_use_id, .. }
                        if self.pending_call_ids.contains(tool_use_id) =>
                    {
                        appended_result_may_match = true;
                    }
                    _ => {}
                }
            }
        }
        self.scanned_len = messages.len();
        appended_result_may_match && super::prompting::observed_node_stack(messages)
    }

    fn record_probe_calls(&mut self, message: &StoredMessage) {
        for block in &message.content {
            if let ContentBlock::ToolUse { id, name, .. } = block
                && matches!(name.as_str(), "httpflow" | "ctf_web_recon")
            {
                self.pending_call_ids.insert(id.clone());
            }
        }
    }
}

/// Keep the discovery entry point and explicitly promoted tools available to
/// local models even when relevance scoring would otherwise drop them.
#[cfg(test)]
pub(super) fn context_adaptive_tools_with_promotions(
    tools: &[ToolDefinition],
    query: &str,
    context_window: usize,
    promoted: &std::collections::HashSet<String>,
) -> Vec<ToolDefinition> {
    if crate::prompt::looks_like_trivial_chat(query) {
        return Vec::new();
    }
    let compact_tools = compact_tool_snapshot(tools);
    context_adaptive_tools_with_compact_promotions(
        tools,
        &compact_tools,
        query,
        context_window,
        promoted,
    )
}

pub(super) fn context_adaptive_tools_with_compact_promotions(
    tools: &[ToolDefinition],
    compact_tools: &CompactToolSnapshot,
    query: &str,
    context_window: usize,
    promoted: &std::collections::HashSet<String>,
) -> Vec<ToolDefinition> {
    let mut selected =
        context_adaptive_tools_from_compact(tools, compact_tools, query, context_window);
    if crate::prompt::looks_like_trivial_chat(query) {
        return selected;
    }
    for (tool, compact) in tools.iter().zip(&compact_tools.definitions) {
        if (tool.name == "tool_help" || promoted.contains(&tool.name))
            && !selected.iter().any(|existing| existing.name == tool.name)
        {
            selected.push(compact.clone());
        }
    }
    selected.sort_by(|a, b| a.name.cmp(&b.name));
    selected
}

impl Agent {
    pub(super) fn compacted_tool_definitions(
        &mut self,
        tools: &Arc<Vec<ToolDefinition>>,
    ) -> Arc<CompactToolSnapshot> {
        if let Some((source, compact)) = &self.compact_tool_cache
            && Arc::ptr_eq(source, tools)
        {
            return Arc::clone(compact);
        }
        let compact = Arc::new(compact_tool_snapshot(tools));
        self.compact_tool_cache = Some((Arc::clone(tools), Arc::clone(&compact)));
        compact
    }

    pub(super) fn uses_compact_context(&self) -> bool {
        let limit = if self.provider.is_local_endpoint() {
            LOCAL_ADAPTIVE_CONTEXT_LIMIT
        } else {
            HOSTED_ADAPTIVE_CONTEXT_LIMIT
        };
        self.provider.context_window() <= limit
    }

    /// Record the persisted todo state at the start of a turn, keyed by the
    /// visible message count, so a later rewind can roll the plan back to
    /// the same point as the transcript.
    fn record_todo_state_snapshot(&mut self) {
        // Stamp the file-checkpoint turn marker at the same point, so
        // edits made by this turn carry the user message's index and
        // /rewind can restore exactly the rewound turns' files.
        crate::tool::code_intel::checkpoint::begin_turn(
            &self.session.id,
            self.session.rewind_target_count(),
        );
        let Ok(state) = crate::todo::load_session_state(&self.session.id) else {
            return;
        };
        let count = self.session.rewind_target_count();
        if let Some(last) = self.todo_state_history.last_mut()
            && last.0 == count
        {
            last.1 = state;
            return;
        }
        self.todo_state_history.push((count, state));
        if self.todo_state_history.len() > MAX_TODO_STATE_HISTORY {
            let excess = self.todo_state_history.len() - MAX_TODO_STATE_HISTORY;
            self.todo_state_history.drain(..excess);
        }
    }

    /// Run a single turn with the given user message
    pub async fn run_once(&mut self, user_message: &str) -> Result<()> {
        self.record_todo_state_snapshot();
        self.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: user_message.to_string(),
                cache_control: None,
            }],
        );
        self.session.save()?;
        if trace_enabled() {
            eprintln!("[trace] session_id {}", self.session.id);
        }
        let _ = self.run_turn(true).await?;
        Ok(())
    }

    pub async fn run_once_capture(&mut self, user_message: &str) -> Result<String> {
        self.record_todo_state_snapshot();
        self.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: user_message.to_string(),
                cache_control: None,
            }],
        );
        self.session.save()?;
        if trace_enabled() {
            eprintln!("[trace] session_id {}", self.session.id);
        }
        self.run_turn(false).await
    }

    /// Run one conversation turn with streaming events via mpsc channel (per-client)
    pub async fn run_once_streaming_mpsc(
        &mut self,
        user_message: &str,
        images: Vec<(String, String)>,
        system_reminder: Option<String>,
        event_tx: mpsc::UnboundedSender<ServerEvent>,
    ) -> Result<()> {
        self.record_todo_state_snapshot();
        // Inject any pending notifications before the user message
        let alerts = self.take_alerts();
        if !alerts.is_empty() {
            let alert_text = format!(
                "[NOTIFICATION]\nYou received {} notification(s) from other agents working in this codebase:\n\n{}\n\nUse the communicate tool to coordinate with other agents (prefer dm; broadcast reaches only your spawned subtree).",
                alerts.len(),
                alerts.join("\n\n---\n\n")
            );
            self.add_message(
                Role::User,
                vec![ContentBlock::Text {
                    text: alert_text,
                    cache_control: None,
                }],
            );
        }

        self.current_turn_system_reminder =
            system_reminder.filter(|value| !value.trim().is_empty());

        if !images.is_empty() {
            let reminder = self
                .current_turn_system_reminder
                .get_or_insert_with(String::new);
            reminder.push_str("\nThe user's attached images are supplied as image content blocks in this message, not only filenames. Inspect those visual inputs directly when answering image questions. The read tool can also inspect supported image files on disk. If image content is unavailable or unsupported, explain that concrete limitation rather than claiming the entire toolset cannot inspect images. Never invent unseen visual details.");
        }

        let mut blocks: Vec<ContentBlock> = images
            .into_iter()
            .map(|(media_type, data)| ContentBlock::Image { media_type, data })
            .collect();
        blocks.push(ContentBlock::Text {
            text: user_message.to_string(),
            cache_control: None,
        });

        if blocks.len() > 1 {
            crate::logging::info(&format!(
                "Agent received message with {} image(s)",
                blocks.len() - 1
            ));
        }

        self.add_message(Role::User, blocks);
        crate::telemetry::record_turn();
        self.session.save()?;
        let turn_started_at = Instant::now();
        let start_message_index = self.message_count();
        self.fire_turn_start_hook("chat");
        let result = self.run_turn_streaming_mpsc(event_tx).await;
        self.current_turn_system_reminder = None;
        self.fire_turn_end_hook(&result, turn_started_at, start_message_index);
        result
    }

    /// Fire the `turn_start` observer hook when a turn begins, before the model
    /// starts generating (and before the first `pre_tool`). This lets external
    /// integrations (terminal multiplexers, status bars) detect that the agent
    /// is actively working during the otherwise-invisible window between prompt
    /// submission and the first tool call. No-op (without building the payload)
    /// when the hook is not configured.
    fn fire_turn_start_hook(&self, source: &str) {
        if !crate::hooks::hook_configured("turn_start") {
            return;
        }
        let mut event = crate::hooks::HookEvent::new("turn_start")
            .session_id(self.session.id.clone())
            .field("MODEL", self.provider_model())
            .field("SOURCE", source.to_string());
        if let Some(cwd) = self.working_dir() {
            event = event.cwd(cwd);
        }
        crate::hooks::dispatch_observer(event);
    }

    /// Fire the `turn_end` observer hook with turn outcome metadata.
    /// No-op (without building the payload) when the hook is not configured.
    fn fire_turn_end_hook(
        &self,
        result: &Result<()>,
        started_at: Instant,
        start_message_index: usize,
    ) {
        // Report auditing is independent of optional observer hooks. The early
        // return below used to silently disable it in ordinary sessions.
        if result.is_ok()
            && self.goal_contract.as_ref().is_some_and(|contract| {
                contract.phase == crate::alphacode_task_types::goal_contract::ContractPhase::Report
            })
        {
            self.run_quality_gate_on_report();
        }
        if !crate::hooks::hook_configured("turn_end") {
            return;
        }
        let status = if result.is_ok() { "ok" } else { "error" };
        let mut event = crate::hooks::HookEvent::new("turn_end")
            .session_id(self.session.id.clone())
            .field("STATUS", status)
            .field("DURATION_MS", started_at.elapsed().as_millis().to_string())
            .field("MODEL", self.provider_model());
        if let Some(cwd) = self.working_dir() {
            event = event.cwd(cwd);
        }
        if let Some(text) = self.latest_assistant_text_after(start_message_index) {
            const LAST_TEXT_LIMIT: usize = 4000;
            let snippet: String = text.chars().take(LAST_TEXT_LIMIT).collect();
            event = event.field("LAST_ASSISTANT_TEXT", snippet);
        }
        if let Err(error) = result {
            const ERROR_LIMIT: usize = 1000;
            let message: String = error.to_string().chars().take(ERROR_LIMIT).collect();
            event = event.field("ERROR", message);
        }

        // Goal contract: add waste metrics to the hook event
        if let Some(ref contract) = self.goal_contract {
            event = event.field("GOAL_CONTRACT_PHASE", contract.phase.as_str());
            event = event.field("GOAL_CONTRACT_TERMINAL", contract.is_terminal().to_string());
            if let Some(ref evidence) = contract.terminal_evidence {
                event = event.field("TERMINAL_EVIDENCE", &evidence.description);
            }
        }

        // Budget enforcer: add metrics to the hook event
        event = event.field(
            "TOTAL_CALLS",
            self.budget_enforcer.total_calls().to_string(),
        );
        event = event.field(
            "POST_GOAL_CALLS",
            self.budget_enforcer.post_goal_calls().to_string(),
        );
        // Waste metrics: one-line efficiency summary for hooks/telemetry.
        if let Some(metrics) = crate::telemetry::waste_metrics::snapshot() {
            event = event.field("WASTE_SUMMARY", metrics.summary_line());
        }

        crate::hooks::dispatch_observer(event);
    }

    /// Run the quality gate on the final report when the goal contract
    /// reaches the Report phase.
    ///
    /// The gate is evidence-backed: claims are checked against the session's
    /// own tool history, so a vulnerability claim is only verified when the
    /// requests and responses it relies on were actually observed.
    fn run_quality_gate_on_report(&self) {
        // Get the latest assistant text as the "report"
        let report = self.last_assistant_text().unwrap_or_default();
        if report.is_empty() {
            return;
        }

        // Run claim checker on the report
        let working_dir = self
            .working_dir()
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());

        // Reconstruct what the session actually did. Without this the checker
        // has nothing to verify against and every network-dependent claim
        // fails closed — which is the correct default, but it would mean a
        // genuinely well-evidenced finding could never pass.
        let evidence =
            crate::agent::claim_checker::SessionEvidence::from_messages(&self.session.messages);
        let results =
            crate::agent::claim_checker::check_all_claims(&report, &working_dir, &evidence);
        let summary = crate::agent::claim_checker::verification_report(&results);

        if results.is_empty() {
            logging::info(
                "Quality gate: no mechanically checkable claims; completeness is not established",
            );
        } else if !results.iter().all(|r| r.verified) {
            logging::warn(&format!(
                "Quality gate: claim verification found issues:\n{}",
                summary
            ));
        } else {
            logging::info("Quality gate: all claims verified");
        }

        // Cite-the-line check: every `path:line` citation in the report is
        // resolved against the file on disk. A citation that contradicts
        // its own claim — the line is past the end of the file, or an
        // "undefined variable" claim names a variable assigned earlier in
        // the same function — is the review-fabrication shape (a claimed
        // NameError for a variable assigned two lines earlier) and is
        // surfaced by name so the claim can be dropped or downgraded.
        let citations = crate::agent::claim_checker::check_citations(&report, &working_dir);
        let contradicted: Vec<&crate::agent::claim_checker::CitationCheck> = citations
            .iter()
            .filter(|check| {
                matches!(
                    check.verdict,
                    crate::agent::claim_checker::CitationVerdict::Contradicted(_)
                )
            })
            .collect();
        if !contradicted.is_empty() {
            let mut detail = String::from("Quality gate: citation check contradicted ");
            detail.push_str(&format!("{} claim(s):\n", contradicted.len()));
            for check in contradicted {
                if let crate::agent::claim_checker::CitationVerdict::Contradicted(why) =
                    &check.verdict
                {
                    detail.push_str(&format!(
                        "  CONTRADICTED: {} (cited {}:{}) - {}\n",
                        check.claim_text, check.path, check.line, why
                    ));
                }
            }
            logging::warn(&detail);
        }
    }

    /// Clear conversation history
    pub fn clear(&mut self) {
        let preserve_canary = self.session.is_canary;
        let preserve_testing_build = self.session.testing_build.clone();
        let preserve_debug = self.session.is_debug;
        let preserve_working_dir = self.session.working_dir.clone();

        self.session.mark_closed();
        self.persist_session_best_effort("pre-clear session close state");
        // `Agent::mark_closed` is bypassed here, so drop the closed session's
        // hook client env ourselves.
        crate::hooks::clear_session_client_env(&self.session.id);
        // The replacement session starts empty; remove the closed session's
        // persisted todo state through the shared lifecycle helper so
        // resuming the old id cannot resurrect its plan.
        if let Err(error) = crate::todo::clear_session_state(&self.session.id) {
            logging::warn(&format!(
                "Failed to clear todo state for closed session {}: {error:#}",
                self.session.id
            ));
        }

        let mut new_session = Session::create(None, None);
        new_session.mark_active();
        new_session.model = Some(self.provider.model());
        new_session.provider_key =
            crate::session::derive_session_provider_key(self.provider.name());
        new_session.is_canary = preserve_canary;
        new_session.testing_build = preserve_testing_build;
        new_session.is_debug = preserve_debug;
        new_session.working_dir = preserve_working_dir;
        new_session.ensure_initial_session_context_message();

        self.session = new_session;
        self.reset_runtime_state_for_session_change();
        self.provider_session_id = None;
        self.seed_compaction_from_session();
    }

    /// Clear provider session so the next turn sends full context.
    pub fn reset_provider_session(&mut self) {
        self.provider_session_id = None;
        self.session.provider_session_id = None;
        self.persist_session_best_effort("provider session reset");
    }

    /// Rewind the conversation to a 1-based visible transcript message index.
    ///
    /// The index is interpreted against the same rendered transcript the TUI
    /// numbers in `/rewind` (user/assistant entries only, tool cards and
    /// system notices excluded). Mapping through raw stored messages instead
    /// would count tool-result messages the UI never numbers, sending
    /// `/rewind N` far earlier than the on-screen message N (issue #432).
    ///
    /// Provider-side resumable sessions are reset so the next request sends the
    /// truncated context from scratch instead of continuing from a stale upstream
    /// conversation.
    pub fn rewind_to_message(&mut self, message_index: usize) -> Result<usize, String> {
        let targets = self.session.rewind_target_stored_indices();
        let message_count = targets.len();
        if message_index == 0 || message_index > message_count {
            return Err(format!(
                "Invalid message number: {}. Valid range: 1-{}",
                message_index, message_count
            ));
        }
        let stored_len = targets[message_index - 1] + 1;

        let removed = message_count - message_index;
        // Capture the pre-rewind todo state for undo, then roll the persisted
        // plan back to the snapshot recorded when the transcript held
        // `message_index` visible messages. Without this, todos created or
        // completed by the rewound-away turns survive and auto-poke
        // resurrects work the transcript no longer contains.
        let current_todo_state =
            crate::todo::load_session_state(&self.session.id).unwrap_or_default();
        let rollback_state = self
            .todo_state_history
            .iter()
            .rev()
            .find(|(count, _)| *count <= message_index)
            .or_else(|| self.todo_state_history.first())
            .map(|(_, state)| state.clone());
        self.rewind_undo_snapshot = Some(RewindUndoSnapshot {
            messages: self.session.messages.clone(),
            provider_session_id: self.provider_session_id.clone(),
            session_provider_session_id: self.session.provider_session_id.clone(),
            visible_message_count: message_count,
            todo_state: current_todo_state,
            todo_state_history: self.todo_state_history.clone(),
        });
        if let Some(state) = rollback_state {
            if let Err(error) = crate::todo::restore_session_state(&self.session.id, &state) {
                logging::warn(&format!(
                    "Failed to roll back todo state on rewind for session {}: {error:#}",
                    self.session.id
                ));
            }
            // The abandoned timeline's snapshots are unreachable now; keep
            // the restored point as the newest baseline.
            self.todo_state_history
                .retain(|(count, _)| *count <= message_index);
            self.todo_state_history.push((message_index, state));
        }
        self.session.truncate_messages(stored_len);
        // Restore files edited by the rewound-away turns to their
        // pre-turn bytes (checkpoints captured by the tool registry).
        // The pre-restore bytes are kept for /rewind undo.
        let file_report = crate::tool::code_intel::checkpoint::restore_to_message(
            &self.session.id,
            message_index,
        );
        if !file_report.is_empty() {
            logging::info(&format!(
                "Rewind file restore for session {}: {}",
                self.session.id,
                file_report.summary()
            ));
        }
        self.session.updated_at = chrono::Utc::now();
        self.provider_session_id = None;
        self.session.provider_session_id = None;
        self.cache_tracker.reset();
        self.locked_tools = None;
        self.reset_tool_output_tracking();
        self.persist_session_best_effort("conversation rewind");
        Ok(removed)
    }

    pub fn undo_rewind(&mut self) -> Result<usize, String> {
        let Some(snapshot) = self.rewind_undo_snapshot.take() else {
            return Err("No rewind to undo.".to_string());
        };

        let current_count = self.session.rewind_target_count();
        let restored = snapshot.visible_message_count.saturating_sub(current_count);
        self.session.replace_messages(snapshot.messages);
        // Restore the todo state and its rollback history alongside the
        // transcript, so undo returns the plan to exactly its pre-rewind
        // contents.
        if let Err(error) =
            crate::todo::restore_session_state(&self.session.id, &snapshot.todo_state)
        {
            logging::warn(&format!(
                "Failed to restore todo state on rewind undo for session {}: {error:#}",
                self.session.id
            ));
        }
        self.todo_state_history = snapshot.todo_state_history;
        // Put the files back alongside the transcript.
        let file_report = crate::tool::code_intel::checkpoint::undo_last_restore(&self.session.id);
        if !file_report.is_empty() {
            logging::info(&format!(
                "Rewind undo file restore for session {}: {}",
                self.session.id,
                file_report.summary()
            ));
        }
        self.provider_session_id = snapshot.provider_session_id;
        self.session.provider_session_id = snapshot.session_provider_session_id;
        self.session.updated_at = chrono::Utc::now();
        self.cache_tracker.reset();
        self.locked_tools = None;
        self.reset_tool_output_tracking();
        self.persist_session_best_effort("conversation rewind undo");
        Ok(restored)
    }

    /// Unlock the tool list so the next API request picks up any new tools.
    /// Called after MCP reload or when the user explicitly wants new tools.
    pub fn unlock_tools(&mut self) {
        if self.locked_tools.is_some() {
            logging::info("Tool list unlocked — next request will pick up current tools");
            self.locked_tools = None;
            self.cache_tracker.reset();
        }
        // Allow the late-MCP-registration recheck to fire once for the next
        // snapshot (e.g. after an explicit `mcp` reload).
        self.mcp_late_register_resolved = false;
    }

    /// Unlock tools if a tool execution may have changed the registry
    /// (e.g., mcp connect/disconnect/reload)
    pub(super) fn unlock_tools_if_needed(&mut self, tool_name: &str) {
        if tool_name == "mcp" {
            self.unlock_tools();
        }
        // Listing or re-enabling tools should not invalidate the prompt cache.
        // Only rebuild when a promotion is absent from the locked snapshot.
        if tool_name == "tool_help"
            && let Some(locked) = self.locked_tools.as_ref()
        {
            let promoted = crate::tool::tool_help::promoted_tools(&self.session.id);
            if promoted.iter().any(|name| {
                !locked.iter().any(|tool| &tool.name == name)
                    && self
                        .allowed_tools
                        .as_ref()
                        .is_none_or(|allowed| allowed.contains(name))
                    && !self.disabled_tools.contains(name)
            }) {
                self.unlock_tools();
            }
        }
    }

    pub fn is_canary(&self) -> bool {
        self.session.is_canary
    }

    pub fn is_debug(&self) -> bool {
        self.session.is_debug
    }

    pub fn set_canary(&mut self, build_hash: &str) {
        self.session.set_canary(build_hash);
        if let Err(err) = self.session.save() {
            logging::error(&format!("Failed to persist canary session state: {}", err));
        }
    }

    /// Mark this session as a debug/test session
    /// Set a custom system prompt override (used by ambient mode).
    /// When set, this replaces the normal system prompt entirely.
    pub fn set_system_prompt(&mut self, prompt: &str) {
        self.system_prompt_override = Some(prompt.to_string());
    }

    pub fn set_debug(&mut self, is_debug: bool) {
        self.session.set_debug(is_debug);
        if let Err(err) = self.session.save() {
            logging::error(&format!("Failed to persist debug session state: {}", err));
        }
    }

    /// Enable or disable memory features for this session.
    pub fn set_memory_enabled(&mut self, enabled: bool) {
        self.memory_enabled = enabled;
        if !enabled {
            crate::memory::clear_pending_memory(&self.session.id);
        }
    }

    /// Mark this session as an inline swarm worker. When enabled, the streaming
    /// loop publishes a throttled output tail to the global bus so a
    /// coordinator can render a live inline gallery viewport for it.
    pub fn set_inline_output_tap(&mut self, enabled: bool) {
        self.inline_output_tap = enabled;
    }

    /// Whether this session streams an inline output tail to the bus.
    pub(crate) fn inline_output_tap(&self) -> bool {
        self.inline_output_tap
    }

    /// Publish the current rolling activity tail to the bus for the
    /// coordinator's inline gallery. No-op unless the inline tap is enabled.
    pub(crate) fn publish_inline_tail(&self) {
        if !self.inline_output_tap {
            return;
        }
        crate::bus::Bus::global().publish(crate::bus::BusEvent::SwarmOutputTail(
            crate::bus::SwarmOutputTail {
                session_id: self.session.id.clone(),
                tail: self.inline_tail.render(),
            },
        ));
    }

    /// Check whether memory features are enabled for this session.
    pub fn memory_enabled(&self) -> bool {
        self.memory_enabled
    }

    /// Set the stdin request channel for interactive stdin forwarding
    pub fn set_stdin_request_tx(
        &mut self,
        tx: tokio::sync::mpsc::UnboundedSender<crate::tool::StdinInputRequest>,
    ) {
        self.stdin_request_tx = Some(tx);
    }

    pub(super) async fn tool_definitions(&mut self) -> Arc<Vec<ToolDefinition>> {
        if self.session.is_canary {
            self.registry.register_selfdev_tools().await;
        }

        // Return locked tools if available (prevents cache invalidation from
        // tools arriving asynchronously after the first API request).
        //
        // Exception: MCP servers connect on a background task and register
        // `mcp__*` tools seconds after the session starts — typically *after*
        // the first turn has already locked the snapshot. We deliberately do
        // NOT block the first turn on MCP connection: servers can be slow or
        // hang, and we want the user to be able to talk to the agent the moment
        // the session spawns. The price is that the first locked snapshot is
        // missing MCP tools, and the only other unlock path fires when the model
        // calls the `mcp` management tool — which it cannot do without first
        // seeing MCP tools (#206).
        //
        // So, exactly once per locked snapshot, if MCP tools have since appeared
        // in the registry, we rebuild. This is a single intentional provider
        // prompt-cache miss (the turn MCP tools first appear). The
        // `mcp_late_register_resolved` flag makes this a one-shot check so we do
        // not rescan the registry on every subsequent turn.
        if let Some(ref locked) = self.locked_tools {
            if self.mcp_late_register_resolved {
                return locked.clone();
            }
            if self.registry_has_new_mcp_tools(locked).await {
                logging::info(
                    "MCP tools registered after first turn locked the tool snapshot — \
                     rebuilding once to expose them. This is one intentional prompt-cache \
                     miss; we accept it so the agent is reachable immediately at spawn \
                     instead of blocking on MCP connection (#206).",
                );
                // Latch the one-shot guard and drop the stale snapshot directly.
                // We intentionally do NOT call `unlock_tools()` here, because that
                // re-arms the guard (it is the explicit-reload path) and would let
                // the recheck fire again on every later turn.
                self.mcp_late_register_resolved = true;
                self.locked_tools = None;
                self.cache_tracker.reset();
            } else {
                // No MCP tools have appeared. They may still be connecting, so
                // leave the guard unset and re-check on the next turn. Once they
                // appear (or never do, after the registry settles) we stop.
                return locked.clone();
            }
        }

        let tools = Arc::new(self.build_filtered_tool_definitions().await);

        // Lock the tool list to prevent cache invalidation when more tools
        // arrive asynchronously mid-session.
        logging::info(&format!(
            "Locking tool list at {} tools for cache stability",
            tools.len()
        ));
        self.locked_tools = Some(tools.clone());
        tools
    }

    /// Build the agent's tool definitions from the registry, applying the
    /// session's `allowed_tools`, `disabled_tools`, self-dev filters, and
    /// progressive disclosure.
    ///
    /// Disclosure trims the *advertised* set only. `Registry::execute` resolves
    /// against the full tool map, so a hidden tool remains callable if the model
    /// names it (and becomes advertised once promoted via `tool_help`).
    async fn build_filtered_tool_definitions(&self) -> Vec<ToolDefinition> {
        let mut tools = self
            .registry
            .advertised_definitions(
                &self.session.id,
                self.allowed_tools.as_ref(),
                &self.disabled_tools,
            )
            .await;
        Self::apply_selfdev_tool_surface(&mut tools, self.session.is_canary);
        // Lock the snapshot in canonical order so it serializes identically
        // to a same-request inclusion of the same set (see
        // `retain_available_tool_definitions`).
        sort_tool_definitions(&mut tools);
        tools
    }

    /// Tailor the `selfdev` tool definition to the session mode.
    ///
    /// The registry stores a single shared `selfdev` tool with a default
    /// (non-self-dev) schema. Self-dev sessions get the full build/test/reload
    /// surface; every other session keeps the lightweight on-ramp surface
    /// (`enter`, `setup`, `reload`, `status`, `find-config`). The tool stays
    /// available in all sessions so the agent can always enter self-dev mode.
    fn apply_selfdev_tool_surface(tools: &mut [ToolDefinition], is_canary: bool) {
        for tool in tools.iter_mut() {
            if tool.name == "selfdev" {
                tool.description =
                    crate::tool::selfdev::SelfDevTool::description_for(is_canary).to_string();
                tool.input_schema = crate::tool::selfdev::SelfDevTool::schema_for(is_canary);
            }
        }
    }

    /// Returns true if the registry contains `mcp__*` tools (subject to the
    /// session's `allowed_tools` filter) that are not present in the currently
    /// locked snapshot. Used to detect the async MCP-registration race (#206).
    async fn registry_has_new_mcp_tools(&self, locked: &[ToolDefinition]) -> bool {
        let registry_names = self.registry.tool_names().await;
        let allowed = self.allowed_tools.as_ref();
        registry_names.iter().any(|name| {
            name.starts_with("mcp__")
                && allowed.map(|set| set.contains(name)).unwrap_or(true)
                && !self.disabled_tools.contains(name)
                && !locked.iter().any(|t| &t.name == name)
        })
    }

    pub async fn tool_names(&self) -> Vec<String> {
        self.tool_definitions_for_debug()
            .await
            .into_iter()
            .map(|tool| tool.name)
            .collect()
    }

    /// Get full tool definitions for debug introspection (bypasses lock)
    pub async fn tool_definitions_for_debug(&self) -> Vec<crate::message::ToolDefinition> {
        if self.session.is_canary {
            self.registry.register_selfdev_tools().await;
        }
        let mut tools = self.registry.definitions(self.allowed_tools.as_ref()).await;
        if !self.disabled_tools.is_empty() {
            tools.retain(|tool| !self.disabled_tools.contains(&tool.name));
        }
        Self::apply_selfdev_tool_surface(&mut tools, self.session.is_canary);
        tools
    }

    pub async fn execute_tool(
        &self,
        name: &str,
        input: serde_json::Value,
    ) -> Result<crate::tool::ToolOutput> {
        self.validate_tool_allowed(name)?;

        let call_id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| format!("debug-{}", d.as_millis()))
            .unwrap_or_else(|_| "debug".to_string());
        let ctx = ToolContext {
            session_id: self.session.id.clone(),
            message_id: self.session.id.clone(),
            tool_call_id: call_id,
            working_dir: self.working_dir().map(PathBuf::from),
            stdin_request_tx: self.stdin_request_tx.clone(),
            graceful_shutdown_signal: Some(self.graceful_shutdown.clone()),
            execution_mode: ToolExecutionMode::Direct,
        };
        self.registry.execute(name, input, ctx).await
    }

    pub fn add_manual_tool_use(
        &mut self,
        tool_call_id: String,
        tool_name: String,
        input: serde_json::Value,
    ) -> Result<String> {
        let message_id = self.add_message(
            Role::Assistant,
            vec![ContentBlock::ToolUse {
                id: tool_call_id,
                name: tool_name,
                input,
                thought_signature: None,
            }],
        );
        self.session.save()?;
        Ok(message_id)
    }

    pub fn add_manual_tool_result(
        &mut self,
        tool_call_id: String,
        output: crate::tool::ToolOutput,
        duration_ms: u64,
    ) -> Result<()> {
        // Same history cap as executed tool results: a manually inserted
        // result is re-sent every turn exactly like a recorded one.
        let output = cap_tool_output_for_history("manual", output);
        let blocks = tool_output_to_content_blocks(tool_call_id, output);
        self.add_message_with_duration(Role::User, blocks, Some(duration_ms));
        self.session.save()?;
        Ok(())
    }

    pub fn add_manual_tool_error(
        &mut self,
        tool_call_id: String,
        error: String,
        duration_ms: u64,
    ) -> Result<()> {
        self.add_message_with_duration(
            Role::User,
            vec![ContentBlock::ToolResult {
                tool_use_id: tool_call_id,
                content: cap_tool_content_for_history("manual", error),
                is_error: Some(true),
            }],
            Some(duration_ms),
        );
        self.session.save()?;
        Ok(())
    }

    pub(super) fn validate_tool_allowed(&self, name: &str) -> Result<()> {
        if let Some(allowed) = self.allowed_tools.as_ref()
            && !allowed.contains(name)
        {
            return Err(anyhow::anyhow!(
                "Tool '{}' is not allowed by this session tool allowlist. Change the session tool configuration to enable it; switching models does not change permissions.",
                name
            ));
        }
        if self.disabled_tools.contains(name) {
            return Err(anyhow::anyhow!("Tool '{}' is disabled", name));
        }
        Ok(())
    }

    /// Restore a session by ID (loads from disk)
    pub fn restore_session(&mut self, session_id: &str) -> Result<SessionStatus> {
        self.restore_session_with_working_dir(session_id, None)
    }

    pub(crate) fn restore_session_with_working_dir(
        &mut self,
        session_id: &str,
        working_dir: Option<&str>,
    ) -> Result<SessionStatus> {
        let restore_start = Instant::now();
        let load_start = Instant::now();
        let mut session = Session::load(session_id)?;
        if let Some(working_dir) = working_dir {
            session.working_dir = Some(working_dir.to_string());
            session.refresh_initial_session_context_message();
        }
        let load_ms = load_start.elapsed().as_millis();
        logging::info(&format!(
            "Restoring session '{}' with {} messages, provider_session_id: {:?}, status: {}",
            session_id,
            session.messages.len(),
            session.provider_session_id,
            session.status.display()
        ));
        let previous_status = session.status.clone();

        let assign_start = Instant::now();
        let previous_session_id = self.session.id.clone();
        // Restore provider_session_id for Claude CLI session resume
        self.provider_session_id = session.provider_session_id.clone();
        self.session = session;
        crate::tool::clear_session_tool_policy(&previous_session_id);
        crate::tool::set_session_tool_policy(
            &self.session.id,
            self.allowed_tools.clone(),
            self.disabled_tools.clone(),
        );
        let assign_ms = assign_start.elapsed().as_millis();

        let reset_start = Instant::now();
        self.reset_runtime_state_for_session_change();
        let restored_soft_interrupts = self.restore_persisted_soft_interrupts();
        let reset_ms = reset_start.elapsed().as_millis();

        let model_start = Instant::now();
        if let Some(model) = self.session.model.clone() {
            let model_request =
                crate::provider::MultiProvider::model_switch_request_for_session_route(
                    &model,
                    self.session.provider_key.as_deref(),
                    self.session.route_api_method.as_deref(),
                );
            if let Err(e) =
                crate::provider::set_model_with_auth_refresh(self.provider.as_ref(), &model_request)
            {
                logging::error(&format!(
                    "Failed to restore session model '{}' via '{}': {}",
                    model, model_request, e
                ));
            }
        } else {
            self.session.model = Some(self.provider.model());
        }
        self.restore_reasoning_effort_from_session();
        let model_ms = model_start.elapsed().as_millis();

        let mark_active_start = Instant::now();
        self.session.mark_active();
        let mark_active_ms = mark_active_start.elapsed().as_millis();
        self.sync_memory_dedup_state_from_session();

        logging::info(&format!(
            "restore_session: loaded session {} with {} messages, calling seed_compaction",
            session_id,
            self.session.messages.len()
        ));
        let compaction_start = Instant::now();
        self.seed_compaction_from_session();
        let compaction_ms = compaction_start.elapsed().as_millis();

        let env_snapshot_start = Instant::now();
        self.log_env_snapshot("resume");
        let env_snapshot_ms = env_snapshot_start.elapsed().as_millis();
        self.fire_session_lifecycle_hook("session_start", "resume");

        let save_start = Instant::now();
        if let Err(err) = self.session.save() {
            logging::error(&format!(
                "Failed to persist resumed session state for {}: {}",
                session_id, err
            ));
        }
        let save_ms = save_start.elapsed().as_millis();

        logging::info(&format!(
            "[TIMING] restore_session: session={}, messages={}, restored_soft_interrupts={}, load={}ms, assign={}ms, reset={}ms, model={}ms, mark_active={}ms, compaction={}ms, env_snapshot={}ms, save={}ms, total={}ms",
            session_id,
            self.session.messages.len(),
            restored_soft_interrupts,
            load_ms,
            assign_ms,
            reset_ms,
            model_ms,
            mark_active_ms,
            compaction_ms,
            env_snapshot_ms,
            save_ms,
            restore_start.elapsed().as_millis(),
        ));
        logging::info(&format!(
            "Session restored: {} messages in session",
            self.session.messages.len()
        ));
        Ok(previous_status)
    }

    /// Get conversation history for sync
    pub fn get_history(&self) -> Vec<HistoryMessage> {
        crate::session::render_messages(&self.session)
            .into_iter()
            .map(|msg| HistoryMessage {
                role: msg.role,
                content: msg.content,
                tool_calls: if msg.tool_calls.is_empty() {
                    None
                } else {
                    Some(msg.tool_calls)
                },
                tool_data: msg.tool_data,
            })
            .collect()
    }

    pub fn get_history_and_rendered_images(
        &self,
    ) -> (Vec<HistoryMessage>, Vec<crate::session::RenderedImage>) {
        let (messages, images) = crate::session::render_messages_and_images(&self.session);
        let history = messages
            .into_iter()
            .map(|msg| HistoryMessage {
                role: msg.role,
                content: msg.content,
                tool_calls: if msg.tool_calls.is_empty() {
                    None
                } else {
                    Some(msg.tool_calls)
                },
                tool_data: msg.tool_data,
            })
            .collect();
        (history, images)
    }

    pub fn get_history_and_rendered_images_with_compacted_history(
        &self,
        compacted_history_visible: usize,
    ) -> (
        Vec<HistoryMessage>,
        Vec<crate::session::RenderedImage>,
        Option<crate::session::RenderedCompactedHistoryInfo>,
    ) {
        let (messages, images, compacted_info) =
            crate::session::render_messages_and_images_with_compacted_history(
                &self.session,
                compacted_history_visible,
            );
        let history = messages
            .into_iter()
            .map(|msg| HistoryMessage {
                role: msg.role,
                content: msg.content,
                tool_calls: if msg.tool_calls.is_empty() {
                    None
                } else {
                    Some(msg.tool_calls)
                },
                tool_data: msg.tool_data,
            })
            .collect();
        (history, images, compacted_info)
    }

    pub fn get_tool_call_summaries(&self, limit: usize) -> Vec<crate::protocol::ToolCallSummary> {
        crate::session::summarize_tool_calls(&self.session, limit)
    }

    /// Start an interactive REPL
    pub async fn repl(&mut self) -> Result<()> {
        // This interactive REPL is the surface with the longest dwell time and
        // it previously showed no wordmark at all — just a one-line heading.
        // Use the shared banner art when the terminal can render it, and fall
        // back to the plain heading so narrow or ASCII-only terminals still
        // get an unambiguous greeting instead of a wrapped logo.
        let banner = crate::alphacode_core::output_style::styled_startup_banner(
            crate::alphacode_core::console::terminal_width(),
        );
        if banner.is_empty() {
            println!("{} - Coding Agent", crate::alphacode_brand::DISPLAY_NAME);
        } else {
            println!("{banner}");
        }
        println!("Type your message, or 'quit' to exit.");

        // Show available skills
        let skills = self.current_skills_snapshot();
        let skill_list = skills.list();
        if !skill_list.is_empty() {
            println!(
                "Available skills: {}",
                skill_list
                    .iter()
                    .map(|s| format!("/{}", s.name))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        println!();

        loop {
            print!("> ");
            io::stdout().flush()?;

            let mut input = String::new();
            let bytes_read = io::stdin().read_line(&mut input)?;
            if bytes_read == 0 {
                // EOF: stdin is closed (piped input exhausted, terminal
                // detached). EOF is a state, not an empty line — treating
                // it as one looped forever, printing a prompt every
                // iteration (200KB of prompts in 5s against a closed
                // pipe). Exit exactly like `quit`.
                println!();
                break;
            }

            let input = input.trim();
            if input.is_empty() {
                continue;
            }

            if input == "quit" || input == "exit" {
                break;
            }

            if input == "clear" {
                self.clear();
                println!("Conversation cleared.");
                continue;
            }

            // Check for skill invocation. Resolve against the registry (not
            // the bare tokenizer) so a `SKILL.md` `name:` field containing
            // spaces, e.g. "My Custom Skill", can still be matched: the
            // bare parse always stops at the first whitespace.
            if let Some(invocation) = skills.resolve_invocation(input) {
                if let Some(skill) = skills.get(invocation.name) {
                    println!("Activating skill: {}", skill.name);
                    println!("{}\n", skill.description);
                    self.active_skill = Some(invocation.name.to_string());
                    if let Some(prompt) = invocation.prompt {
                        if let Err(e) = self.run_once(prompt).await {
                            eprintln!("\nError: {}\n", e);
                        }
                        println!();
                    }
                    continue;
                } else {
                    println!("Unknown skill: /{}", invocation.name);
                    println!(
                        "Available: {}",
                        skills
                            .list()
                            .iter()
                            .map(|s| format!("/{}", s.name))
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                    continue;
                }
            }

            if let Err(e) = self.run_once(input).await {
                eprintln!("\nError: {}\n", e);
            }

            println!();
        }

        // Extract memories from session before exiting
        self.extract_session_memories().await;

        Ok(())
    }

    /// Extract memories from the session transcript
    /// Returns the number of memories extracted, or 0 if none/skipped
    pub async fn extract_session_memories(&self) -> usize {
        if !self.memory_enabled {
            return 0;
        }

        // Need at least 4 messages for meaningful extraction
        if self.session.messages.len() < 4 {
            return 0;
        }

        if logging::logging_enabled() {
            logging::info(&format!(
                "Extracting memories from {} messages",
                self.session.messages.len()
            ));
        }

        // Build transcript
        let mut transcript = String::with_capacity(self.session.messages.len().saturating_mul(64));
        for msg in &self.session.messages {
            let role = match msg.role {
                Role::User => "User",
                Role::Assistant => "Assistant",
                Role::Unknown => "Unknown",
            };
            transcript.push_str("**");
            transcript.push_str(role);
            transcript.push_str("**:\n");
            for block in &msg.content {
                match block {
                    ContentBlock::Text { text, .. } => {
                        transcript.push_str(text);
                        transcript.push('\n');
                    }
                    ContentBlock::ToolUse { name, .. } => {
                        transcript.push_str("[Used tool: ");
                        transcript.push_str(name);
                        transcript.push_str("]\n");
                    }
                    ContentBlock::ToolResult { content, .. } => {
                        transcript.push_str("[Result: ");
                        if content.len() > 200 {
                            transcript.push_str(crate::util::truncate_str(content, 200));
                            transcript.push_str("...");
                        } else {
                            transcript.push_str(content);
                        }
                        transcript.push_str("]\n");
                    }
                    ContentBlock::Reasoning { .. }
                    | ContentBlock::ReasoningTrace { .. }
                    | ContentBlock::AnthropicThinking { .. }
                    | ContentBlock::OpenAIReasoning { .. } => {}
                    ContentBlock::Image { .. } => {
                        transcript.push_str("[Image]\n");
                    }
                    ContentBlock::OpenAICompaction { .. } => {
                        transcript.push_str("[OpenAI native compaction]\n");
                    }
                    ContentBlock::Unknown => {}
                }
            }
            transcript.push('\n');
        }

        if !crate::memory::memory_llm_judge_available() {
            logging::info("Memory extraction skipped: LLM judge unavailable");
            return 0;
        }

        // Extract using sidecar
        let sidecar = crate::sidecar::Sidecar::new();
        match sidecar.extract_memories(&transcript).await {
            Ok(extracted) if !extracted.is_empty() => {
                let manager = self
                    .session
                    .working_dir
                    .as_deref()
                    .map(|dir| crate::memory::MemoryManager::new().with_project_dir(dir))
                    .unwrap_or_default();
                let mut stored_count = 0;

                for memory in &extracted {
                    let category = crate::memory::MemoryCategory::from_extracted(&memory.category);

                    let trust = match memory.trust.as_str() {
                        "high" => crate::memory::TrustLevel::High,
                        "low" => crate::memory::TrustLevel::Low,
                        _ => crate::memory::TrustLevel::Medium,
                    };

                    let entry = crate::memory::MemoryEntry::new(category, &memory.content)
                        .with_source(&self.session.id)
                        .with_trust(trust);

                    if manager.remember_project(entry).is_ok() {
                        stored_count += 1;
                    }
                }

                if stored_count > 0 {
                    logging::info(&format!("Extracted {} memories from session", stored_count));
                }
                stored_count
            }
            Ok(_) => 0,
            Err(e) => {
                logging::info(&format!("Memory extraction skipped: {}", e));
                0
            }
        }
    }
}

#[cfg(test)]
mod token_efficiency_tests {
    use super::*;

    fn definition(name: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.to_string(),
            description: String::new(),
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    fn stored(role: Role, content: Vec<ContentBlock>) -> StoredMessage {
        StoredMessage {
            id: "m".to_string(),
            role,
            content,
            display_role: None,
            timestamp: None,
            tool_duration_ms: None,
            token_usage: None,
        }
    }

    fn text(role: Role, text: &str) -> StoredMessage {
        stored(
            role,
            vec![ContentBlock::Text {
                text: text.to_string(),
                cache_control: None,
            }],
        )
    }

    /// The same set must serialize in the same order whether it arrived as
    /// a locked snapshot or via same-request appends, and unavailable
    /// tools must still be retained out via the sorted-names search.
    #[test]
    fn retain_available_canonicalizes_tool_order() {
        let available: Vec<String> = ["browser", "httpflow", "jwt", "read"]
            .iter()
            .map(|name| name.to_string())
            .collect();
        let mut locked = Arc::new(vec![
            definition("read"),
            definition("browser"),
            definition("jwt"),
        ]);
        let mut appended = Arc::new(vec![
            definition("jwt"),
            definition("read"),
            definition("gone"),
            definition("browser"),
        ]);
        retain_available_tool_definitions(&mut locked, &available);
        retain_available_tool_definitions(&mut appended, &available);
        let names = |tools: &[ToolDefinition]| {
            tools
                .iter()
                .map(|tool| tool.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&locked), ["browser", "jwt", "read"]);
        assert_eq!(names(&locked), names(&appended));
    }

    #[test]
    fn trivial_chat_requires_greeting_without_tool_continuation() {
        assert!(trivial_chat_without_tool_continuation(&[text(
            Role::User,
            "hello"
        )]));
        assert!(!trivial_chat_without_tool_continuation(&[text(
            Role::User,
            "fix the bug"
        )]));
        // A greeting after earlier work is still a greeting turn.
        assert!(trivial_chat_without_tool_continuation(&[
            text(Role::User, "fix the bug"),
            text(Role::Assistant, "done"),
            text(Role::User, "hi"),
        ]));
        // A tool result after the greeting means a continuation is pending.
        assert!(!trivial_chat_without_tool_continuation(&[
            text(Role::User, "hi"),
            stored(
                Role::Assistant,
                vec![ContentBlock::ToolUse {
                    id: "1".to_string(),
                    name: "read".to_string(),
                    input: serde_json::json!({}),
                    thought_signature: None,
                }],
            ),
            stored(
                Role::User,
                vec![ContentBlock::ToolResult {
                    tool_use_id: "1".to_string(),
                    content: "ok".to_string(),
                    is_error: None,
                }],
            ),
        ]));
    }

    /// The watermark must agree with the full last-24 scan at every step,
    /// including a probe call recorded before the result arrives and a
    /// history shrink (compaction) forcing a re-prime.
    #[test]
    fn node_stack_watermark_matches_full_scan() {
        let probe_use = |id: &str| {
            stored(
                Role::Assistant,
                vec![ContentBlock::ToolUse {
                    id: id.to_string(),
                    name: "httpflow".to_string(),
                    input: serde_json::json!({"url": "https://lab.example/"}),
                    thought_signature: None,
                }],
            )
        };
        let probe_result = |id: &str, powered_by: &str| {
            stored(
                Role::User,
                vec![ContentBlock::ToolResult {
                    tool_use_id: id.to_string(),
                    content: format!(
                        "HTTP 200 OK\nURL: https://lab.example/\nx-powered-by: {powered_by}\n\nbody"
                    ),
                    is_error: None,
                }],
            )
        };
        let mut scan = ObservedNodeStackScan::default();
        let mut messages = vec![text(Role::User, "assess https://lab.example")];
        let steps: Vec<Vec<StoredMessage>> = vec![
            vec![probe_use("a")],
            vec![probe_result("a", "PHP")],
            vec![text(Role::Assistant, "not node")],
            vec![probe_use("b")],
            vec![probe_result("b", "Express")],
        ];
        assert_eq!(
            scan.check(&messages),
            super::prompting::observed_node_stack(&messages)
        );
        for step in steps {
            messages.extend(step);
            assert_eq!(
                scan.check(&messages),
                super::prompting::observed_node_stack(&messages),
                "watermark disagreed at {} messages",
                messages.len()
            );
        }
        // History shrink re-primes instead of trusting the watermark.
        messages.truncate(1);
        assert_eq!(
            scan.check(&messages),
            super::prompting::observed_node_stack(&messages)
        );
    }
}

#[cfg(test)]
#[path = "turn_execution/local_context_tests.rs"]
mod local_context_tests;
