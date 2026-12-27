use super::{Registry, Tool, ToolContext, ToolExecutionClass, ToolOutput};
use crate::alphacode_app_core::bus::{BatchSubcallProgress, BatchSubcallState};
use crate::alphacode_app_core::message::ToolCall;
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use tokio::sync::Mutex;

const BATCH_IMAGE_BYTES: usize = 28 * 1024 * 1024;
const MAX_PARALLEL: usize = 20;
/// Per-subcall retained text: one subcall may keep as much as a single
/// native tool result, never more.
const BATCH_TEXT_BYTES: usize = super::MAX_TOOL_OUTPUT_CHARS - 2_000;
/// Aggregate text allowance added per subcall. The aggregate used to be
/// one flat [`BATCH_TEXT_BYTES`] shared by up to 20 calls (~1.4k each),
/// while the same calls issued as native parallel tool calls keep
/// 16 x 30k = 480k chars. Scaling with count restores breadth without
/// matching that ceiling: the cap below is half of native parallel, so
/// one batch result still cannot dominate the working set the way 16
/// separate results legitimately can.
const BATCH_TEXT_BYTES_PER_CALL: usize = 14_000;
const BATCH_AGGREGATE_TEXT_BYTES_CAP: usize = 240_000;

/// Total text budget for a batch of `count` subcalls: never below the
/// old flat aggregate (small batches keep today's behaviour), scaling
/// per call, capped at half the native-parallel ceiling.
fn batch_aggregate_text_bytes(count: usize) -> usize {
    BATCH_TEXT_BYTES
        .max(count.saturating_mul(BATCH_TEXT_BYTES_PER_CALL))
        .min(BATCH_AGGREGATE_TEXT_BYTES_CAP)
}
const COMPACT_SUCCESS_BYTES: usize = 768;
const COMPACT_ERROR_BYTES: usize = 2048;

pub(crate) fn generic_batch_schema() -> Value {
    json!({
        "type": "object",
        "required": ["tool_calls"],
        "properties": {
            "intent": super::intent_schema_property(),
            "compact": {
                "type": "boolean",
                "description": "Return short head/tail previews for checks where full output is unnecessary."
            },
            "tool_calls": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["tool"],
                    "properties": {
                        "tool": {
                            "type": "string",
                            "description": "Tool name."
                        },
                        "intent": super::intent_schema_property()
                    },
                    "additionalProperties": true
                },
                "minItems": 1,
                "maxItems": MAX_PARALLEL
            }
        }
    })
}

#[derive(Debug, Clone)]
struct BatchExecutionProgress {
    start_epoch: u64,
    states: Vec<BatchSubcallState>,
    running: HashSet<usize>,
    completed: usize,
    last_completed: Option<String>,
}

impl BatchExecutionProgress {
    fn new(total: usize) -> Self {
        Self {
            start_epoch: 0,
            states: vec![BatchSubcallState::Pending; total],
            running: HashSet::new(),
            completed: 0,
            last_completed: None,
        }
    }
}

/// Identity of one batch sub-call, used both for progress correlation and
/// as the sub-call's `tool_call_id` when it is dispatched.
///
/// The id is namespaced by the parent batch call's own id. The engagement
/// receipt ledger keys recorded calls by `tool_call_id` for the whole
/// session, so a bare `batch-{index}-{tool}` id is identical for every
/// `batch` invocation in the session: a second batch containing the same
/// tool at the same position then collides with the first batch's receipts
/// in `reserve` and fails with "already recorded or indeterminate" even
/// though it is a distinct call. Namespacing by the parent call keeps
/// distinct batches distinct, while a genuine replay of the *same* batch
/// call re-derives the same sub-call ids and still hits the reconcile
/// path — the protection the ledger exists for.
fn subcall_id(parent_call_id: &str, index: usize, tool_name: &str) -> String {
    format!("{parent_call_id}:batch-{}-{tool_name}", index + 1)
}

/// One prepared sub-call. `progress_call` is built once, with a bounded
/// summary of the input: progress events are published on every start and
/// completion, and cloning every sub-call's full input (a large write or
/// patch payload, say) into each event — under the progress mutex — made
/// publication quadratic in batch size and payload size. Consumers render
/// id/name/intent and short label fields, which the summary preserves.
struct BatchSubcall {
    index: usize,
    name: String,
    input: Value,
    progress_call: ToolCall,
}

/// Upper bound on the input summary carried by a progress event.
const PROGRESS_INPUT_SUMMARY_BYTES: usize = 1024;
/// Per-field cap inside an over-bound summary.
const PROGRESS_FIELD_CHARS: usize = 256;

/// Rough serialized size, computed by walking without allocating.
fn value_size_estimate(value: &Value) -> usize {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => 8,
        Value::String(text) => text.len() + 2,
        Value::Array(items) => {
            2 + items.iter().map(value_size_estimate).sum::<usize>() + items.len()
        }
        Value::Object(map) => {
            2 + map
                .iter()
                .map(|(key, value)| key.len() + 3 + value_size_estimate(value))
                .sum::<usize>()
                + map.len()
        }
    }
}

/// The input as progress consumers may see it: verbatim when small,
/// otherwise top-level scalars only (strings truncated), nested values
/// replaced by their shape, plus a truncation marker with the size.
fn progress_input_summary(input: &Value) -> Value {
    let size = value_size_estimate(input);
    if size <= PROGRESS_INPUT_SUMMARY_BYTES {
        return input.clone();
    }
    let mut summary = serde_json::Map::new();
    if let Value::Object(map) = input {
        for (key, value) in map {
            let kept = match value {
                Value::String(text) if text.chars().count() > PROGRESS_FIELD_CHARS => {
                    let truncated: String = text.chars().take(PROGRESS_FIELD_CHARS).collect();
                    Value::String(format!("{truncated}…"))
                }
                Value::Array(items) => Value::String(format!("[{} items omitted]", items.len())),
                Value::Object(nested) => {
                    Value::String(format!("{{{} fields omitted}}", nested.len()))
                }
                other => other.clone(),
            };
            summary.insert(key.clone(), kept);
        }
    }
    summary.insert("_progress_input_truncated".to_string(), Value::Bool(true));
    summary.insert(
        "_input_bytes_estimate".to_string(),
        Value::from(size as u64),
    );
    Value::Object(summary)
}

fn prepare_subcalls(parent_call_id: &str, calls: Vec<(String, Value)>) -> Vec<BatchSubcall> {
    calls
        .into_iter()
        .enumerate()
        .map(|(index, (name, input))| {
            let progress_call = ToolCall {
                id: subcall_id(parent_call_id, index, &name),
                name: name.clone(),
                input: progress_input_summary(&input),
                intent: ToolCall::intent_from_input(&input),
                thought_signature: None,
            };
            BatchSubcall {
                index,
                name,
                input,
                progress_call,
            }
        })
        .collect()
}

fn ordered_batch_subcalls(
    subcalls: &[BatchSubcall],
    progress: &BatchExecutionProgress,
) -> Vec<BatchSubcallProgress> {
    subcalls
        .iter()
        .map(|subcall| BatchSubcallProgress {
            index: subcall.index + 1,
            tool_call: subcall.progress_call.clone(),
            state: progress
                .states
                .get(subcall.index)
                .copied()
                .unwrap_or(BatchSubcallState::Pending),
        })
        .collect()
}

fn publish_batch_progress(
    ctx: &ToolContext,
    subcalls: &[BatchSubcall],
    progress: &BatchExecutionProgress,
) {
    let running = subcalls
        .iter()
        .filter(|subcall| progress.running.contains(&subcall.index))
        .map(|subcall| subcall.progress_call.clone())
        .collect();

    crate::bus::Bus::global().publish(crate::bus::BusEvent::BatchProgress(
        crate::bus::BatchProgress {
            session_id: ctx.session_id.clone(),
            tool_call_id: ctx.tool_call_id.clone(),
            total: subcalls.len(),
            completed: progress.completed,
            last_completed: progress.last_completed.clone(),
            running,
            subcalls: ordered_batch_subcalls(subcalls, progress),
        },
    ));
}

async fn record_batch_start(
    ctx: &ToolContext,
    subcalls: &[BatchSubcall],
    progress: &Mutex<BatchExecutionProgress>,
    index: usize,
) -> bool {
    let snapshot = {
        let mut progress = progress.lock().await;
        // A stop can be reset while earlier calls drain. A changed epoch
        // still cancels admission for this batch, including later writes.
        if ctx
            .graceful_shutdown_signal
            .as_ref()
            .is_some_and(|signal| signal.is_set() || signal.epoch() != progress.start_epoch)
        {
            return false;
        }
        if let Some(state) = progress.states.get_mut(index) {
            *state = BatchSubcallState::Running;
        }
        progress.running.insert(index);
        progress.clone()
    };
    // Publish after dropping the mutex so subscribers never serialize
    // behind (or block) the scheduler's progress lock.
    publish_batch_progress(ctx, subcalls, &snapshot);
    true
}

async fn record_batch_completion(
    ctx: &ToolContext,
    subcalls: &[BatchSubcall],
    progress: &Mutex<BatchExecutionProgress>,
    index: usize,
    tool_name: &str,
    failed: bool,
) {
    let snapshot = {
        let mut progress = progress.lock().await;
        progress.running.remove(&index);
        if let Some(state) = progress.states.get_mut(index) {
            *state = if failed {
                BatchSubcallState::Failed
            } else {
                BatchSubcallState::Succeeded
            };
        }
        progress.completed = progress.completed.saturating_add(1);
        progress.last_completed = Some(tool_name.to_string());
        progress.clone()
    };
    publish_batch_progress(ctx, subcalls, &snapshot);
}

pub struct BatchTool {
    registry: Registry,
    /// Optional extra read budget, test injection only. Production
    /// read-only groups draw the session budget (plus process ceiling)
    /// via `acquire_read_only_permits`, the same permits native
    /// parallel runs use; an extra process permit here would
    /// double-acquire the ceiling and could starve stacked batches.
    read_budget: Option<std::sync::Arc<tokio::sync::Semaphore>>,
}

impl BatchTool {
    pub fn new(registry: Registry) -> Self {
        Self {
            registry,
            read_budget: None,
        }
    }

    /// Inject a private read budget so cap/queue semantics are testable
    /// without contending on (or draining) the shared process pool.
    #[cfg(test)]
    fn with_read_budget(
        registry: Registry,
        read_budget: std::sync::Arc<tokio::sync::Semaphore>,
    ) -> Self {
        Self {
            registry,
            read_budget: Some(read_budget),
        }
    }
}

#[derive(Deserialize)]
struct BatchInput {
    #[serde(default)]
    compact: bool,
    tool_calls: Vec<ToolCallInput>,
}

#[derive(Deserialize, Clone)]
struct ToolCallInput {
    #[serde(alias = "name")]
    tool: String,
    #[serde(default)]
    parameters: Option<Value>,
}

impl ToolCallInput {
    fn resolved_parameters(self) -> (String, Value) {
        if let Some(params) = self.parameters {
            return (self.tool, params);
        }
        (self.tool, Value::Object(Default::default()))
    }
}

/// Try to fix common LLM mistakes in batch tool_calls:
/// - Parameters placed at the same level as "tool" instead of nested under "parameters"
/// - "name" used instead of "tool" for the tool name key
/// - "arguments", "args", or "input" used instead of "parameters"
fn normalize_batch_input(mut input: Value) -> Value {
    if let Some(calls) = input.get_mut("tool_calls").and_then(|v| v.as_array_mut()) {
        for call in calls.iter_mut() {
            if let Some(obj) = call.as_object_mut() {
                // Normalize "name" -> "tool" if the model used the wrong key
                if !obj.contains_key("tool")
                    && let Some(name_val) = obj.remove("name")
                {
                    obj.insert("tool".to_string(), name_val);
                }

                if obj.get("parameters").is_none_or(Value::is_null) {
                    obj.remove("parameters");
                    for alias in ["arguments", "args", "input"] {
                        if let Some(alias_val) = obj.remove(alias) {
                            obj.insert("parameters".to_string(), alias_val);
                            break;
                        }
                    }
                }

                // Canonical batch calls may keep the display intent beside
                // `parameters`. Forward it into the effective tool input so
                // live progress events and the nested tool execution retain it.
                let top_level_intent = obj
                    .get("intent")
                    .and_then(|value| value.as_str())
                    .map(str::trim)
                    .filter(|intent| !intent.is_empty())
                    .map(ToString::to_string);
                if let Some(intent) = top_level_intent
                    && let Some(params) = obj.get_mut("parameters").and_then(Value::as_object_mut)
                {
                    params.insert("intent".to_string(), Value::String(intent));
                }

                // Reuse the shared provider-shape recovery for encoded JSON,
                // singleton arrays, and bare URLs before merging sibling fields.
                if let Some(parameters) = obj
                    .get("parameters")
                    .filter(|value| !value.is_object())
                    .cloned()
                {
                    let normalized = ToolCall::normalize_input_to_object(parameters);
                    obj.insert("parameters".to_string(), normalized);
                }

                if !obj.contains_key("parameters") && obj.contains_key("tool") {
                    let tool_name = obj.get("tool").cloned();
                    let mut params = serde_json::Map::new();
                    let keys: Vec<String> = obj.keys().filter(|k| *k != "tool").cloned().collect();
                    for key in keys {
                        if let Some(val) = obj.remove(&key) {
                            params.insert(key, val);
                        }
                    }
                    if !params.is_empty() {
                        obj.insert("parameters".to_string(), Value::Object(params));
                    }
                    if let Some(name) = tool_name {
                        obj.insert("tool".to_string(), name);
                    }
                } else if obj.get("parameters").is_some_and(Value::is_object) {
                    let keys: Vec<String> = obj
                        .keys()
                        .filter(|key| {
                            !matches!(
                                key.as_str(),
                                "tool" | "name" | "parameters" | "arguments" | "args" | "input"
                            )
                        })
                        .cloned()
                        .collect();
                    for key in keys {
                        if let Some(value) = obj.remove(&key)
                            && let Some(parameters) =
                                obj.get_mut("parameters").and_then(Value::as_object_mut)
                        {
                            parameters.entry(key).or_insert(value);
                        }
                    }
                }
            }
        }
    }
    input
}

struct BatchResult {
    index: usize,
    failed: bool,
    output: ToolOutput,
    omitted_images: usize,
}

// Keep a prefix in request order. Earlier calls can displace later images,
// so a slow first call cannot change which attachments reach the model.
fn collect_result(results: &mut Vec<BatchResult>, result: BatchResult, limit: usize) {
    let has_images = !result.output.images.is_empty();
    let at = results.partition_point(|prior| prior.index < result.index);
    results.insert(at, result);
    if !has_images {
        return;
    }
    let mut remaining = limit;
    for item in results {
        let before = item.output.images.len();
        item.output.images.retain(|image| {
            if image.data.len() > remaining {
                remaining = 0;
                return false;
            }
            remaining -= image.data.len();
            true
        });
        item.omitted_images += before - item.output.images.len();
        if item.omitted_images > 0 {
            remaining = 0;
        }
    }
}

/// Give small results their full size before sharing the rest among large
/// results. The order of completion must not change the output budget.
fn result_budgets(sizes: &[usize], mut remaining: usize) -> Vec<usize> {
    let mut order: Vec<_> = (0..sizes.len()).collect();
    order.sort_unstable_by_key(|&i| (sizes[i], i));
    let mut budgets = vec![0; sizes.len()];
    for (rank, i) in order.into_iter().enumerate() {
        budgets[i] = sizes[i].min(remaining / (sizes.len() - rank));
        remaining -= budgets[i];
    }
    budgets
}

fn batch_preview(text: &str, budget: usize) -> String {
    const GAP: &str = "\n... (truncated) ...\n";
    if budget <= GAP.len() {
        if text.len() <= budget {
            return text.to_string();
        }
        if budget <= 3 {
            return crate::util::truncate_str(text, budget).to_string();
        }
        return format!("{}...", crate::util::truncate_str(text, budget - 3));
    }
    let available = budget.saturating_sub(GAP.len());
    let tail_bytes = available / 3;
    let head = crate::util::truncate_str(text, available - tail_bytes);
    let tail = text.len().saturating_sub(tail_bytes);
    let tail = &text[text.ceil_char_boundary(tail)..];
    format!("{head}{GAP}{tail}")
}

impl BatchTool {
    async fn run_subcall(
        &self,
        ctx: &ToolContext,
        subcalls: &[BatchSubcall],
        progress: &Mutex<BatchExecutionProgress>,
        index: usize,
        compact: bool,
    ) -> Option<BatchResult> {
        if !record_batch_start(ctx, subcalls, progress, index).await {
            return None;
        }
        let BatchSubcall { name, input, .. } = &subcalls[index];
        let sub_ctx = ctx.for_subcall(subcall_id(&ctx.tool_call_id, index, name));
        let result = self.registry.execute(name, input.clone(), sub_ctx).await;
        let failed = result.is_err();
        record_batch_completion(ctx, subcalls, progress, index, name, failed).await;
        let mut output = match result {
            Ok(out) => out,
            Err(error) => ToolOutput::new(super::agent_facing_error(name, &error)),
        };
        // Release large payloads as calls finish, before waiting for slow siblings.
        let limit = match (compact, failed) {
            (true, false) => COMPACT_SUCCESS_BYTES,
            (true, true) => COMPACT_ERROR_BYTES,
            _ => BATCH_TEXT_BYTES,
        };
        if output.output.len() > limit {
            output.output = batch_preview(&output.output, limit);
        }
        output.metadata = None;
        Some(BatchResult {
            index,
            failed,
            output,
            omitted_images: 0,
        })
    }
}

#[async_trait]
impl Tool for BatchTool {
    fn name(&self) -> &str {
        "batch"
    }

    fn description(&self) -> &str {
        "Group up to 20 independent calls in one turn. Read-only commands run concurrently within the configured cap. Writes and external effects stay ordered. Use compact for short previews."
    }

    fn parameters_schema(&self) -> Value {
        generic_batch_schema()
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let start_epoch = ctx
            .graceful_shutdown_signal
            .as_ref()
            .map_or(0, |signal| signal.epoch());
        anyhow::ensure!(
            !ctx.graceful_shutdown_signal
                .as_ref()
                .is_some_and(|signal| signal.is_set()),
            "Batch interrupted before dispatch. No calls started."
        );
        let input = normalize_batch_input(input);
        let params: BatchInput = serde_json::from_value(input)?;

        if params.tool_calls.is_empty() {
            return Err(anyhow::anyhow!("No tool calls provided"));
        }

        if params.tool_calls.len() > MAX_PARALLEL {
            return Err(anyhow::anyhow!(
                "Maximum {} tool calls allowed per batch",
                MAX_PARALLEL
            ));
        }

        // Check for disallowed tools
        for tc in &params.tool_calls {
            anyhow::ensure!(
                tc.tool.len() <= super::MAX_TOOL_NAME_BYTES,
                "Batch tool name is too long; expected at most {} bytes",
                super::MAX_TOOL_NAME_BYTES
            );
            if Registry::resolve_tool_name(&tc.tool) == "batch" {
                return Err(anyhow::anyhow!("Cannot batch the 'batch' tool"));
            }
        }

        // Execute read-only groups concurrently and publish progress for each call.
        let num_tools = params.tool_calls.len();
        use futures::StreamExt;
        let subcalls = prepare_subcalls(
            &ctx.tool_call_id,
            params
                .tool_calls
                .into_iter()
                .map(|tc| {
                    let (name, input) = tc.resolved_parameters();
                    (Registry::resolve_tool_name(&name).to_string(), input)
                })
                .collect(),
        );
        let progress = Mutex::new(BatchExecutionProgress::new(num_tools));
        {
            let snapshot = {
                let mut initial = progress.lock().await;
                initial.start_epoch = start_epoch;
                initial.clone()
            };
            publish_batch_progress(&ctx, &subcalls, &snapshot);
        }

        let cap = crate::alphacode_app_core::agent::parallel_tools::parallel_read_only_cap();
        let mut results = Vec::with_capacity(num_tools);
        let mut start = 0;
        // The end sentinel drains the final read group through the same bounded
        // scheduler as every prefix. Never dispatch across a mutation barrier.
        for index in 0..=num_tools {
            if let Some(subcall) = subcalls.get(index)
                && self
                    .registry
                    .execution_class_ref(&subcall.name, &subcall.input)
                    .await
                    == ToolExecutionClass::ReadOnly
            {
                continue;
            }
            if start < index {
                let mut jobs = Vec::with_capacity(index - start);
                for i in start..index {
                    // Draw from the shared process-wide read budget before
                    // marking the sub-call running: under swarm contention
                    // excess read-only calls queue here (still visibly
                    // Pending in batch progress) instead of multiplying
                    // fan-out per worker. Uncontended, a permit is always
                    // available and single-batch behavior is unchanged.
                    // Draw from the *session* budget (which also draws
                    // the process ceiling), not the process pool alone:
                    // process-only let one session stack native 16 +
                    // batch 16 = 32, and swarm workers sharing only
                    // batch split the initial pool 2-per-worker.
                    let budget = crate::alphacode_app_core::agent::parallel_tools::session_read_only_semaphore(
                        &ctx.session_id,
                    );
                    let extra_budget = self.read_budget.clone();
                    let compact = params.compact;
                    // Bind shared references first so each job future copies
                    // them instead of moving the owned batch state.
                    let batch = self;
                    let ctx = &ctx;
                    let subcalls = &subcalls;
                    let progress = &progress;
                    jobs.push(async move {
                        let _permits =
                            crate::alphacode_app_core::agent::parallel_tools::acquire_read_only_permits(
                                budget,
                            )
                            .await;
                        let _extra_permit = match extra_budget {
                            Some(extra) => extra.acquire_owned().await.ok(),
                            None => None,
                        };
                        batch.run_subcall(ctx, subcalls, progress, i, compact).await
                    });
                }
                let mut running = futures::stream::iter(jobs).buffer_unordered(cap);
                while let Some(result) = running.next().await {
                    if let Some(result) = result {
                        collect_result(&mut results, result, BATCH_IMAGE_BYTES);
                    }
                }
                if results.len() < index {
                    break;
                }
            }
            if index < num_tools {
                let Some(result) = self
                    .run_subcall(&ctx, &subcalls, &progress, index, params.compact)
                    .await
                else {
                    break;
                };
                collect_result(&mut results, result, BATCH_IMAGE_BYTES);
            }
            start = index + 1;
        }

        if results.len() < num_tools {
            // Report outcomes in request order without replaying a partially
            // executed batch or presenting skipped calls as successful.
            let mut summary = format!(
                "Batch interrupted. {} of {} calls completed before interruption. Check effects before retrying.",
                results.len(),
                num_tools
            );
            let progress = progress.lock().await;
            for BatchSubcall { index, name, .. } in &subcalls {
                use std::fmt::Write as _;
                let state = match progress.states[*index] {
                    BatchSubcallState::Pending => "skipped",
                    BatchSubcallState::Succeeded => "succeeded",
                    BatchSubcallState::Failed => "failed",
                    BatchSubcallState::Running => "outcome unknown",
                };
                let _ = write!(summary, "\n[{}] {name} {state}", *index + 1);
            }
            anyhow::bail!(summary);
        }

        let sizes: Vec<_> = results.iter().map(|r| r.output.output.len()).collect();
        let notices = results.iter().filter(|r| r.omitted_images > 0).count();
        let aggregate = batch_aggregate_text_bytes(num_tools);
        let budgets = result_budgets(&sizes, aggregate.saturating_sub(notices * 64));
        let mut output = String::with_capacity(budgets.iter().sum::<usize>() + num_tools * 48);
        let mut images = Vec::new();
        let mut failed_tools = Vec::new();
        for (result, budget) in results.into_iter().zip(budgets) {
            use std::fmt::Write as _;
            let name = &subcalls[result.index].name;
            let _ = writeln!(output, "--- [{}] {} ---", result.index + 1, name);
            if result.failed {
                failed_tools.push(name.as_str());
            }
            if result.omitted_images > 0 {
                let _ = writeln!(
                    output,
                    "[{} attachment(s) omitted. Request separately.]",
                    result.omitted_images
                );
            }
            images.extend(result.output.images);
            let text = result.output.output;
            if text.len() > budget {
                output.push_str(&batch_preview(&text, budget));
            } else {
                output.push_str(&text);
            }
            output.push_str("\n\n");
        }
        let error_count = failed_tools.len();
        let success_count = num_tools - error_count;

        if error_count > 0 {
            crate::logging::warn(&format!(
                "[tool:batch] {} of {} subcalls failed for {} in session {}: {}",
                error_count,
                num_tools,
                ctx.tool_call_id,
                ctx.session_id,
                failed_tools.join(", ")
            ));
        }

        output.push_str(&format!(
            "Completed: {} succeeded, {} failed",
            success_count, error_count
        ));

        let mut result = ToolOutput::new(output);
        result.images = images;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_tool_core::{ToolContext, ToolExecutionMode};
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[derive(Default)]
    struct ProbeState {
        read_active: AtomicUsize,
        read_max: AtomicUsize,
        write_active: AtomicUsize,
        write_max: AtomicUsize,
        write_order: Mutex<Vec<String>>,
    }

    struct ProbeTool {
        class: ToolExecutionClass,
        state: Arc<ProbeState>,
    }

    #[async_trait]
    impl Tool for ProbeTool {
        fn name(&self) -> &str {
            match self.class {
                ToolExecutionClass::ReadOnly => "probe_read",
                _ => "probe_write",
            }
        }

        fn description(&self) -> &str {
            "scheduler probe"
        }

        fn parameters_schema(&self) -> Value {
            json!({
                "type": "object",
                "properties": { "id": { "type": "string" } }
            })
        }

        fn execution_class(&self, _input: &Value) -> ToolExecutionClass {
            self.class
        }

        async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
            let id = input
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string();
            let (active, max) = match self.class {
                ToolExecutionClass::ReadOnly => (&self.state.read_active, &self.state.read_max),
                _ => (&self.state.write_active, &self.state.write_max),
            };
            if id == "stop-and-reset" {
                let signal = ctx.graceful_shutdown_signal.as_ref().unwrap();
                signal.fire();
                signal.reset();
            }
            let now = active.fetch_add(1, Ordering::SeqCst) + 1;
            max.fetch_max(now, Ordering::SeqCst);
            if !matches!(self.class, ToolExecutionClass::ReadOnly) {
                self.state.write_order.lock().unwrap().push(id.clone());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            active.fetch_sub(1, Ordering::SeqCst);
            Ok(ToolOutput::new(id.clone()).with_labeled_image("image/png", id.clone(), id))
        }
    }

    #[test]
    fn image_limit_preserves_request_order_when_first_call_finishes_last() {
        let mut results = Vec::new();
        for index in [2, 1, 0] {
            let result = BatchResult {
                index,
                failed: false,
                output: ToolOutput::new(String::new()).with_labeled_image(
                    "image/png",
                    "abcd".to_owned(),
                    index.to_string(),
                ),
                omitted_images: 0,
            };
            collect_result(&mut results, result, 6);
        }
        for (index, item) in results.iter().enumerate() {
            assert_eq!(item.index, index);
            assert_eq!(item.output.images.len(), usize::from(index == 0));
            assert_eq!(item.omitted_images, usize::from(index != 0));
        }
    }

    fn probe_context() -> ToolContext {
        ToolContext {
            session_id: "batch-scheduler-test".to_string(),
            message_id: "message".to_string(),
            tool_call_id: "batch".to_string(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: ToolExecutionMode::Direct,
        }
    }

    #[tokio::test]
    async fn stop_during_read_prevents_a_later_write_even_after_reset() {
        let _env_guard = crate::storage::lock_test_env();
        let registry = Registry::empty();
        let state = Arc::new(ProbeState::default());
        {
            let mut tools = registry.tools.write().await;
            for (name, class) in [
                ("probe_read", ToolExecutionClass::ReadOnly),
                ("probe_write", ToolExecutionClass::Mutating),
            ] {
                tools.insert(
                    name.into(),
                    Arc::new(ProbeTool {
                        class,
                        state: Arc::clone(&state),
                    }),
                );
            }
        }
        let batch = BatchTool::new(registry);
        let mut ctx = probe_context();
        ctx.graceful_shutdown_signal = Some(crate::alphacode_agent_runtime::InterruptSignal::new());
        let calls = json!({"tool_calls": [
            {"tool": "probe_read", "parameters": {"id": "stop-and-reset"}},
            {"tool": "probe_write", "parameters": {"id": "must-not-start"}}
        ]});
        let error = batch.execute(calls, ctx).await.err().unwrap().to_string();
        assert!(error.contains("[1] probe_read succeeded"));
        assert!(error.contains("[2] probe_write skipped"));
        assert_eq!(state.write_max.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn pre_cancelled_batch_never_dispatches() {
        let batch = BatchTool::new(Registry::empty());
        let mut ctx = probe_context();
        let stop = crate::alphacode_agent_runtime::InterruptSignal::new();
        stop.fire();
        ctx.graceful_shutdown_signal = Some(stop);
        let calls = json!({"tool_calls": [{"tool": "probe_read"}]});
        let error = batch.execute(calls, ctx).await.err().unwrap().to_string();
        assert!(error.contains("No calls started"));
    }

    #[test]
    fn aggregate_text_budget_scales_with_call_count() {
        // Small batches keep the old flat aggregate; breadth batches
        // scale per call instead of sharing 28k twenty ways.
        assert_eq!(batch_aggregate_text_bytes(1), BATCH_TEXT_BYTES);
        assert_eq!(batch_aggregate_text_bytes(2), BATCH_TEXT_BYTES);
        assert_eq!(batch_aggregate_text_bytes(3), 42_000);
        assert_eq!(batch_aggregate_text_bytes(10), 140_000);
        // Capped at half the native-parallel ceiling (16 x 30k).
        assert_eq!(batch_aggregate_text_bytes(20), 240_000);
        assert_eq!(batch_aggregate_text_bytes(usize::MAX), 240_000);
    }

    #[test]
    fn small_results_donate_unused_space_in_input_order() {
        assert_eq!(result_budgets(&[1000, 10, 20, 1000], 100), [35, 10, 20, 35]);
        assert_eq!(result_budgets(&[1, 2, 3], 100), [1, 2, 3]);
        assert_eq!(result_budgets(&[100, 100, 100], 10), [3, 3, 4]);
    }

    #[test]
    fn compact_previews_preserve_unicode_and_final_status() {
        let text = format!("begin {} finished", "\u{754c}".repeat(10_000));
        let preview = batch_preview(&text, COMPACT_SUCCESS_BYTES);
        assert!(preview.len() <= COMPACT_SUCCESS_BYTES);
        assert!(preview.starts_with("begin "));
        assert!(preview.contains("(truncated)"));
        assert!(preview.ends_with(" finished"));
    }

    #[test]
    fn batch_progress_distinguishes_pending_running_and_completed_calls() {
        let subcalls = prepare_subcalls(
            "parent-call",
            vec![
                ("read".to_string(), json!({"file_path": "a.rs"})),
                ("read".to_string(), json!({"file_path": "b.rs"})),
                ("write".to_string(), json!({"file_path": "c.rs"})),
            ],
        );
        let mut progress = BatchExecutionProgress::new(subcalls.len());
        assert_eq!(
            ordered_batch_subcalls(&subcalls, &progress)
                .iter()
                .map(|call| call.state)
                .collect::<Vec<_>>(),
            vec![
                BatchSubcallState::Pending,
                BatchSubcallState::Pending,
                BatchSubcallState::Pending,
            ]
        );

        progress.states[0] = BatchSubcallState::Succeeded;
        progress.states[1] = BatchSubcallState::Running;
        progress.running.insert(1);
        assert_eq!(
            ordered_batch_subcalls(&subcalls, &progress)
                .iter()
                .map(|call| call.state)
                .collect::<Vec<_>>(),
            vec![
                BatchSubcallState::Succeeded,
                BatchSubcallState::Running,
                BatchSubcallState::Pending,
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn batch_overlaps_read_only_groups_but_caps_and_serializes_writes() {
        // Batch subcalls are dispatched through `Registry::execute`, which runs
        // the process-global `pre_tool` gate. Serialize against tests that
        // install one, or a leaked policy script blocks the probes and the
        // concurrency assertions below fail nondeterministically.
        let _env_guard = crate::storage::lock_test_env();
        let state = Arc::new(ProbeState::default());
        let registry = Registry::empty();
        {
            let mut tools = registry.tools.write().await;
            tools.insert(
                "probe_read".to_string(),
                Arc::new(ProbeTool {
                    class: ToolExecutionClass::ReadOnly,
                    state: Arc::clone(&state),
                }),
            );
            tools.insert(
                "probe_write".to_string(),
                Arc::new(ProbeTool {
                    class: ToolExecutionClass::Mutating,
                    state: Arc::clone(&state),
                }),
            );
        }
        let batch = BatchTool::new(registry);
        let read_ids: Vec<String> = (1
            ..=crate::alphacode_app_core::agent::parallel_tools::PARALLEL_READ_ONLY_CAP + 1)
            .map(|index| format!("r{index}"))
            .collect();
        let mut calls: Vec<Value> = read_ids
            .iter()
            .map(|id| json!({"tool": "probe_read", "parameters": {"id": id}}))
            .collect();
        calls.extend([
            json!({"tool": "probe_write", "parameters": {"id": "w1"}}),
            json!({"tool": "probe_write", "parameters": {"id": "w2"}}),
        ]);
        let result = batch
            .execute(json!({"tool_calls": calls}), probe_context())
            .await
            .expect("batch probe should execute");

        let read_max = state.read_max.load(Ordering::SeqCst);
        let write_max = state.write_max.load(Ordering::SeqCst);
        assert!(
            (2..=crate::alphacode_app_core::agent::parallel_tools::PARALLEL_READ_ONLY_CAP)
                .contains(&read_max),
            "read cap/overlap: {read_max}"
        );
        assert_eq!(write_max, 1, "mutations must remain serialized");
        assert_eq!(
            *state.write_order.lock().unwrap(),
            vec!["w1".to_string(), "w2".to_string()]
        );
        assert!(result.output.contains("--- [1] probe_read ---"));
        assert!(
            result
                .output
                .contains(&format!("--- [{}] probe_write ---", read_ids.len() + 2))
        );
        assert_eq!(
            result
                .images
                .iter()
                .map(|image| image.data.as_str())
                .collect::<Vec<_>>(),
            read_ids
                .iter()
                .map(String::as_str)
                .chain(["w1", "w2"])
                .collect::<Vec<_>>(),
            "batch must preserve images in call order despite concurrent completion",
        );
    }

    async fn probe_read_registry(state: &Arc<ProbeState>) -> Registry {
        let registry = Registry::empty();
        registry.tools.write().await.insert(
            "probe_read".to_string(),
            Arc::new(ProbeTool {
                class: ToolExecutionClass::ReadOnly,
                state: Arc::clone(state),
            }),
        );
        registry
    }

    fn probe_read_calls(count: usize) -> Value {
        json!({"tool_calls": (0..count)
            .map(|index| json!({"tool": "probe_read", "parameters": {"id": format!("r{index}")}}))
            .collect::<Vec<_>>()})
    }

    /// Swarm burst smoothing: two workers stacking batches must share one
    /// read budget instead of each fanning out to the per-batch cap.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_batches_share_one_read_budget() {
        let _env_guard = crate::storage::lock_test_env();
        let state = Arc::new(ProbeState::default());
        let budget = Arc::new(tokio::sync::Semaphore::new(2));
        let first =
            BatchTool::with_read_budget(probe_read_registry(&state).await, Arc::clone(&budget));
        let second =
            BatchTool::with_read_budget(probe_read_registry(&state).await, Arc::clone(&budget));
        let mut first_ctx = probe_context();
        first_ctx.tool_call_id = "batch-first".to_string();
        let mut second_ctx = probe_context();
        second_ctx.tool_call_id = "batch-second".to_string();

        let (first_result, second_result) = tokio::join!(
            first.execute(probe_read_calls(6), first_ctx),
            second.execute(probe_read_calls(6), second_ctx),
        );
        for result in [first_result, second_result] {
            let result = result.expect("batch probe should execute");
            assert!(result.output.contains("Completed: 6 succeeded, 0 failed"));
        }
        let read_max = state.read_max.load(Ordering::SeqCst);
        assert!(
            read_max <= 2,
            "shared budget must bound combined fan-out, saw {read_max}"
        );
    }

    /// Excess read-only calls queue on the budget (not yet running) and
    /// drain once a permit frees; nothing is dropped or reordered away.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn read_group_queues_until_budget_frees() {
        let _env_guard = crate::storage::lock_test_env();
        let state = Arc::new(ProbeState::default());
        let budget = Arc::new(tokio::sync::Semaphore::new(1));
        let held = Arc::clone(&budget).acquire_owned().await.unwrap();
        let batch =
            BatchTool::with_read_budget(probe_read_registry(&state).await, Arc::clone(&budget));
        let running =
            tokio::spawn(async move { batch.execute(probe_read_calls(2), probe_context()).await });

        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(
            state.read_active.load(Ordering::SeqCst),
            0,
            "queued reads must not start while the budget is exhausted"
        );
        drop(held);
        let result = running
            .await
            .expect("batch task should finish")
            .expect("batch probe should execute");
        assert!(result.output.contains("Completed: 2 succeeded, 0 failed"));
        assert_eq!(state.read_max.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn progress_events_carry_bounded_input_summaries() {
        let large = "x".repeat(100_000);
        let subcalls = prepare_subcalls(
            "parent-call",
            vec![
                (
                    "write".to_string(),
                    json!({
                        "file_path": "big.rs",
                        "intent": "write the generated file",
                        "content": large,
                        "nested": {"a": 1, "b": 2},
                    }),
                ),
                ("read".to_string(), json!({"file_path": "small.rs"})),
            ],
        );
        // Small inputs pass through verbatim; labels and intent survive.
        assert_eq!(
            subcalls[1].progress_call.input,
            json!({"file_path": "small.rs"})
        );
        let summary = &subcalls[0].progress_call.input;
        assert_eq!(summary["file_path"], "big.rs");
        assert_eq!(summary["_progress_input_truncated"], true);
        assert!(
            summary["_input_bytes_estimate"].as_u64().unwrap() > 100_000,
            "{summary}"
        );
        assert!(
            value_size_estimate(summary) <= PROGRESS_INPUT_SUMMARY_BYTES,
            "summary must stay bounded: {}",
            value_size_estimate(summary)
        );
        assert_eq!(
            subcalls[0].progress_call.intent.as_deref(),
            Some("write the generated file")
        );
        // The executed input is untouched.
        assert_eq!(
            subcalls[0].input["content"].as_str().unwrap().len(),
            100_000
        );
    }

    #[test]
    fn subcall_ids_are_namespaced_by_the_parent_batch_call() {
        // Distinct batch invocations never share a sub-call id, even with
        // the same tool at the same position.
        assert_ne!(
            subcall_id("call-A", 0, "http"),
            subcall_id("call-B", 0, "http")
        );
        // Distinct positions (and tools) within one batch never share one.
        assert_ne!(
            subcall_id("call-A", 0, "http"),
            subcall_id("call-A", 1, "http")
        );
        assert_ne!(
            subcall_id("call-A", 0, "http"),
            subcall_id("call-A", 0, "read")
        );
        // A genuine replay of the same batch call re-derives the same id,
        // so the recorded-call guard still reconciles instead of
        // re-executing.
        assert_eq!(
            subcall_id("call-A", 2, "http"),
            subcall_id("call-A", 2, "http")
        );
    }

    struct CountingTool {
        name: &'static str,
        class: ToolExecutionClass,
        executions: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Tool for CountingTool {
        fn name(&self) -> &str {
            self.name
        }

        fn description(&self) -> &str {
            "ledger regression probe"
        }

        fn parameters_schema(&self) -> Value {
            json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string" },
                    "id": { "type": "string" }
                }
            })
        }

        fn execution_class(&self, _input: &Value) -> ToolExecutionClass {
            self.class
        }

        async fn execute(&self, _input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
            self.executions.fetch_add(1, Ordering::SeqCst);
            Ok(ToolOutput::new(format!("{} ok", self.name)))
        }
    }

    fn engagement_batch_context(session: &str, parent_call_id: &str) -> ToolContext {
        ToolContext {
            session_id: session.to_string(),
            message_id: "message".to_string(),
            tool_call_id: parent_call_id.to_string(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: ToolExecutionMode::Direct,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn batch_subcalls_do_not_collide_across_batches_in_an_engagement_session() {
        // `Registry::execute` runs the process-global `pre_tool` gate and
        // the engagement ledger is file-backed; serialize against tests
        // that install either, as the scheduler probe test above does.
        let _env_guard = crate::storage::lock_test_env();
        let session = format!("batch-ledger-{}", uuid::Uuid::new_v4());
        crate::engagement_runtime::ensure_started(&session, "batch ledger regression")
            .expect("engagement session should start");

        let executions = Arc::new(AtomicUsize::new(0));
        let registry = Registry::empty();
        {
            let mut tools = registry.tools.write().await;
            tools.insert(
                "http".to_string(),
                Arc::new(CountingTool {
                    name: "http",
                    class: ToolExecutionClass::ReadOnly,
                    executions: Arc::clone(&executions),
                }),
            );
            tools.insert(
                "probe_write".to_string(),
                Arc::new(CountingTool {
                    name: "probe_write",
                    class: ToolExecutionClass::Mutating,
                    executions: Arc::clone(&executions),
                }),
            );
        }
        let batch = BatchTool::new(registry);
        let calls = || {
            json!({"tool_calls": [
                {"tool": "http", "parameters": {"url": "https://fixture.test/one"}},
                {"tool": "http", "parameters": {"url": "https://fixture.test/two"}},
                {"tool": "http", "parameters": {"url": "https://fixture.test/three"}},
                {"tool": "probe_write", "parameters": {"id": "w1"}},
            ]})
        };

        // First batch in the session: every sub-call executes, on both the
        // concurrent read-only path and the serial mutating path.
        let first = batch
            .execute(calls(), engagement_batch_context(&session, "call-A"))
            .await
            .expect("first batch should execute");
        assert!(
            first.output.contains("Completed: 4 succeeded, 0 failed"),
            "{}",
            first.output
        );
        assert_eq!(executions.load(Ordering::SeqCst), 4);

        // A second, distinct batch with the same tools at the same
        // positions is not a replay: every sub-call executes again. Before
        // the fix these all failed with "already recorded or
        // indeterminate; reconcile before replay", because the ledger keys
        // were bare `batch-{index}-{tool}` shared by every batch in the
        // session.
        let second = batch
            .execute(calls(), engagement_batch_context(&session, "call-B"))
            .await
            .expect("second batch should execute");
        assert!(
            second.output.contains("Completed: 4 succeeded, 0 failed"),
            "{}",
            second.output
        );
        assert_eq!(executions.load(Ordering::SeqCst), 8);

        // A genuine replay of the first batch call — same parent call id,
        // as a crash-resume re-dispatch produces — still hits the
        // recorded-call guard on every sub-call and re-executes nothing.
        let replay = batch
            .execute(calls(), engagement_batch_context(&session, "call-A"))
            .await
            .expect("replay should be reconciled, not executed");
        assert!(
            replay.output.contains("Completed: 0 succeeded, 4 failed"),
            "{}",
            replay.output
        );
        assert!(
            replay.output.contains("reconcile before replay"),
            "{}",
            replay.output
        );
        assert_eq!(executions.load(Ordering::SeqCst), 8);
    }
}
