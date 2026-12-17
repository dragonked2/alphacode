# Alphacode audit: provider request volume, token waste, speed, and output

**Scope.** Living code-review inventory of the single-package Cargo workspace `alphacode`
(`src/alphacode_*` are modules, not packages). Sections 2–8 preserve the earlier
1.1.34/1.1.35 audit and are historical unless restated in the current-source
follow-up below. **VERIFIED** means observed in source, not measured production
frequency or proof that a request is unnecessary. **INFERRED** items need
investigation. This is not an exhaustive or measured root-cause analysis.
Provider behavior and source references must be rechecked before changes.

Do not remove useful validation, compaction, titles, or memory calls just
because they use a provider request. Required conversation history and tool
results must be preserved. Do not cache or deduplicate inference responses
without checking context, freshness, side effects, and whether the user asked
for a distinct generation.

This document is also the "teach alphacode your knowledge" artifact: it records
how alphacode talks to providers, why it can hit rate limits, where requests are
wasted, and how to keep it fast — so future changes don't reintroduce waste.

**Current-source follow-up (2026-12-17).** The 1.1.34/1.1.35 statements below
are historical and are not a current implementation contract. Provider
streaming defaults to 30 attempts (`MAX_STREAM_ATTEMPTS = 30`), and outer turn
recovery is capped by the configured stream budget; keep this 30-attempt default
as requested. Swarm
fan-out now defaults to 8 concurrent workers (still configurable), and
periodic autosave skips disk work when the session has no unpersisted changes.
The autosave dirty check compares persisted metadata by reference to avoid
cloning compaction summaries on idle ticks. Long sessions use append-only
session journals with size-scaled snapshots; replay skips damaged lines,
salvages complete glued records, backs up corruption, and schedules a clean
snapshot on the next save.
Recovery prompts carry the persisted parent objective, and crash recovery now
selects the newest readable checkpoint with a state snapshot (skipping corrupt
and legacy metadata-only generations), regardless of whether it has a Git
commit reference. `request_dedup` is integrated at the MultiProvider
boundary: it serializes equal in-flight fingerprints but does not coalesce them
or reduce total provider requests. The active code also caps Anthropic tool
descriptions and caches read-only tool results within a turn; re-check the
cited source before relying on older items. Deep-swarm instructions now balance
parallel speed and independent coverage against worker startup/provider-call
cost; unused worker slots and optional critique findings no longer imply that
the task graph should grow. Memory relevance reuses LLM judgments only when
the exact query and candidate fingerprint match; changed inputs are re-judged.
Swarm heartbeat recovery revalidates the exact stale task and stale timestamp
under the plan write lock before requeueing; it cancels any active provider turn
for the stale worker first. Late task-start callbacks and heartbeats are ignored
when their worker is no longer the current assignee.
Autonomous worker prompt construction now fails
closed on unreadable persisted project state rather than silently dropping the
parent objective; coordinator and recovery prompts use the same fail-closed
state loading, and recovery no longer repeats the objective/phase in both
system and user context. Session route selection is now journaled and replayed, with
legacy entries that lack the new field leaving the snapshot route intact. Long
autonomous objectives keep both their opening goal and closing criteria within
the prompt cap. Active missions now rehydrate a compact objective, acceptance,
checkpoint, and evidence summary into the dynamic prompt after restart or
compaction, while the full continuation playbook stays out of routine requests.
Starting a different mission clears objective-bound criteria and checkpoints.
The GUI starts with a fresh draft and resumes saved chats only on explicit
selection. Startup retains a valid launch directory even when it is the home or
OneDrive root; the desktop process passes that directory explicitly to its
bridge child, and the Windows folder picker uses it when active/saved workspace
state is unavailable. Picker activation is marshalled to the GUI event thread;
the owned dialog opens only after foreground activation is acknowledged.
Windows/system and installation directories are not auto-bound as projects;
the GUI falls back to its last valid workspace in those launcher cases. Every
folder-picker entry point passes the UI's active path during backend startup.
The GUI deliberately opens on a fresh draft; saved chats remain available for
explicit selection.
Malformed persisted goal-contract progress now fails closed
instead of silently erasing criterion evidence; explicitly starting a different
mission clears the old contract. Overnight cancellation polls persisted run status during an
active coordinator turn, signals the agent's graceful-stop path, and records
cancellation as completion instead of waiting for the four-hour turn ceiling or
marking it failed. Auto-generated session titles are local by default; model
title generation requires `features.ai_session_titles`. Provider catalog
refreshes are cached/scheduled by provider rather than fetched for every lookup.
Investigation evidence IDs are documented as exact runtime receipt IDs;
`attach` and `classify_control` may recover from an unrecognized label only
when the named lead has exactly one usable experiment receipt, and return the
canonical receipt ID. Other evidence actions return exact-ID guidance and
receipt listings, and `record_attempt` requires cited receipts to be present in
the durable investigation evidence ledger. Drained
receipt IDs now use a bucketed SHA-256 side index, rebuilt from the append-only
archive if interrupted; the ever-growing hash set is no longer serialized into
every engagement state transaction, and full history hashes load only for
audit/export. Exact archived-receipt lookup falls back to the archive when the
side index misses, so index loss cannot make a real receipt ID appear unknown.
Receipt discovery is paged (50 by default, up to 100 per call) across archived
and live exact IDs. Archive pages are read with bounded memory even when the
append-only file spans a months-long engagement; archived IDs are marked
non-attachable, and interrupted drains avoid duplicate archive lines.
Already attached evidence can resume from its artifact after live-receipt
eviction only after checking the evidence SHA-256 and matching the archive when
present. Archive drains retain source records if serialization or writes fail,
preserve exchange order on rollback, and truncate a torn trailing JSONL record
before retrying an append. TODO
writes round-trip `blocked_by`, reject unknown/self/cyclic dependencies and attempts to start or
complete work before prerequisites, and clear stale completion confidence on
reopen while preserving tool-owned history. Deferred TODO observations now
trigger at most one end-of-turn review continuation in standard and streaming
agent loops, including internally managed-tool providers; both agent and TUI
paths persist the reminder before clearing its observation log. Final finding confidence is stored
from validation/adversarial review; completion-confidence threshold logic is
shared with the TUI, and newly completed TODO sets receive one bounded
evidence-review continuation in the core agent. Confidence now requires the
reproduction, boundary, and impact evidence core before reaching medium/high;
all gates passing can reach high, while `certain` is never inferred from a
single validation bundle. Any negative adversarial-review adjustment lowers
confidence one level; a clean review does not raise it without new evidence.
Repeated completion/confidence gate deliveries now derive the prior gate type
from the persisted transcript and use the shorter targeted reminder, avoiding
re-sending the full coaching text on an unchanged retry without an ephemeral
counter that can be lost on restart.
Active mission prompts now bound objective/checkpoint/criterion text and list
sizes, prioritize unverified acceptance criteria, and avoid resending the
validation plan separately when the runtime contract already contains it; full
mission data remains durable and runtime gates still evaluate the full contract.
A progressive-disclosure, read-only `mission` tool exposes the complete saved
criteria on demand, including bounded pages for long acceptance lists, so
compact prompts do not strand the agent when a mission has more criteria than
the active reminder includes.
These additions are based on
static source review. No build, compile, test, or performance benchmark has
been run for the current changes.

---

## 1. Request-volume model

**What to measure.** Rate limiting can depend on request frequency, input and
output tokens, provider quotas, and concurrency. Production request traces are
needed to establish the cause for a particular session. Request count comes from (a) one provider call
per agent iteration, (b) nested retry layers, (c) extra "useless" provider calls
beside the main turn, and (d) re-emission/continuation turns. Request size comes
from re-sending the full conversation + full tool schemas + full system prompt on
*every* call. `cache_control`/prompt caching reduces **billing**, not wire bytes;
Compaction and context or payload limits can reduce what is sent.

**Historical retry inventory.** The earlier code review found retry bounds and
anti-multiplication guards — `stream_retry_exhausted`,
`saw_output`, `requires_manual_retry`, `is_hard_quota_error`, `provider_manages_tools`,
`native_tool_started`, `attempted_*` once-flags, `tried_models`, unavailability TTL,
credential breaker, 429-not-provider-retried + app-level `stream_rate_limit_retry_budget`.
The **useless/duplicate requests** below are *extra requests*, which is what
inflates counts on top of retry. Current stream attempts remain configurable up
to 30; turn-level provider-error recovery shares that budget.

---

## 2. What is sent on EVERY provider request (Anthropic + OpenAI)

(VERIFIED, agent request-size audit.) Each model call rebuilds and re-sends a
complete body; there is no diff/templating. **Anthropic** POST `/v1/messages`:
`model`, `max_tokens`, `system` (static+dynamic), full `messages[]`, full `tools[]`,
`metadata.user_id`, `thinking`, `output_config.effort`, `temperature`, `service_tier`,
`stream`. **OpenAI** POST `/responses`: `model`, `instructions`, full `input[]`,
full `tools[]`, `tool_choice`, `parallel_tool_calls:false`, `stream`, `store:false`,
`include:["reasoning.encrypted_content"]`, `max_output_tokens`, `reasoning`,
`service_tier`, `context_management`, `prompt_cache_key`, `prompt_cache_retention`.
**Retries re-send the entire body.** `resume_session_id` is ignored by Anthropic
and OpenAI (only deprecated claude-cli uses `--resume`). **OpenAI persistent
WebSocket is the only exception**: `previous_response_id` + incremental `input`
(`websocket_continuation.rs`), but `tools`, `instructions`, `reasoning`, etc. are
still re-sent, and any reconnect resets to full resend. **Anthropic has no
equivalent.**

**Per-message replayed:** Text, base64 Image, ToolUse, ToolResult,
AnthropicThinking(signature), OpenAIReasoning(encrypted_content). **Not replayed:**
`Reasoning`, `ReasoningTrace`. Tool results appended each iteration are in the
next call's full resend. **Appended extras re-sent every call:** ephemeral
`<system-reminder>` memory message, `capability_brief` "Live session capabilities",
dynamic system block, optional timestamps.

---

## 3. Prompt caching reduces cost, NOT bytes

(VERIFIED.) **Anthropic** `cache_control:{type:"ephemeral",ttl}` up to **4
breakpoints** = system(1)+tools(1)+messages(2; second-to-last assistant=READ,
last=WRITE); `anthropic-beta: prompt-caching-2024-07-31`; TTL 5m or `1h`
(`ttl:"1h"`, default `CACHE_TTL_1H=true`); OAuth adds
`prompt-caching-scope-2026-01-05`, etc. **OpenAI** no cache header; stable
`instructions`, `store:false`, `prompt_cache_key`, `prompt_cache_retention`
(24h for gpt-5.x), automatic prefix cache. **App-side caches reduce local
rebuilding, not wire bytes:** `cached_tools`, `cached_static_prompt`,
`Session::provider_messages`, `locked_tools`. **KV-cache-miss notices are
telemetry only.** Compaction **invalidates** cache.

---

## 4. Additional provider work to measure (A–Z)

This inventory includes additional calls, local-only checks, and dormant paths.
It does not prove that every listed path fires a request or should be removed. Marked VERIFIED
(read in code) / INFERRED. **Retry-related multipliers are listed in §5 but are
out of scope to change.**

A. **Auto session title.** Historical audit found an inference request behind
   `should_auto_generate_title`. Current `server/auto_title.rs` derives the
   default title locally from the first user prompt; inference title generation
   requires explicit `features.ai_session_titles` opt-in. No default provider
   request remains for this feature.
B. **Compaction summarization.** `alphacode_base/compaction.rs:1407`
   `complete_simple(SUMMARY_PROMPT…)`; `generate_compaction_artifact` →
   `native_compact` first; proactive + context-limit compaction. **Extra request**,
   but it pays back by shrinking all later requests. *Fix:* prefer provider-native
   compaction; don't compact when just over threshold; reuse existing summary;
   ensure it's not triggered redundantly right after a trigger. VERIFIED.
   *(not retry; out of "leave retry alone" scope but not a retry-logic change.)*
C. **OpenAI native compaction.** `native_compact` POST `/responses/compact`;
   `context_management` auto-compaction. Extra request; pays back. VERIFIED.
D. **Provider-unavailable checks.** `provider_precheck_unavailable_reason`,
   `provider_unavailability_detail_for_account`, `record_provider_unavailable…`
   (5-min TTL) — local checks, usually **no** request; but `prefetch_models`
   OAuth-catalog forced-refresh+retry (`provider_interface.rs`, `openai_provider_impl.rs`)
   **does** hit `/models`. VERIFIED.
E. **Catalog / model listing.** `prefetch_models`, `available_models`,
   `available_models_for_switching`, `model_routes`, `catalog_refresh.rs`,
   `refresh_free_pool_from_gateway` (`GET /v1/models`; **defined but not called**).
   Extra `/models` requests, not inference. Current provider runtimes use cached
   model lists and scheduled refresh paths; refresh still intentionally contacts
   providers when stale or explicitly requested. VERIFIED.
F. **Model validation.** TUI onboarding `model_validation.rs`
   `provider.complete_simple(...)`. Real **inference request** to verify a model.
   Only needed when adding/changing provider. VERIFIED.
G. **Auth-test.** `cli/auth_test/choice.rs` `complete_simple`. Real inference
   request; user-invoked. VERIFIED.
H. **Auth refresh.** OAuth forced-refresh + retry; OpenAI proactive refresh;
   Copilot `TOKEN_EXCHANGE_MAX_ATTEMPTS=5`; these hit auth endpoints, not
   inference, but are extra requests. **Retry-class — left untouched.** VERIFIED.
I. **Usage / credit / billing.** `request_audit` classifies `usage`/`credits`/
   `billing`; provider usage queries. Extra requests, not inference. VERIFIED.
J. **Sidecar.** `alphacode_base/sidecar.rs:270` `complete_simple`. Separate
   helper inference; check it isn't called per token. VERIFIED (call site);
   INFERRED (frequency).
K. **Goal evaluator / interrupts.** `alphacode_app_core` goal/evaluator +
   interrupt paths that call provider. Extra inference. INFERRED.
L. **Memory.** memory prompt built non-blocking, injected as ephemeral reminder
   (`persist_memory_injections` default false); memory extraction/embeddings
   (`alphacode_embedding`, `alphacode_memory_types`) may make provider/embedding
   calls. INFERRED + VERIFIED (injection). *Fix:* keep memory out of cached
   prefix; don't re-inject unchanged memory; don't embed per turn if unchanged.
M. **Embeddings.** `alphacode_embedding` calls embedding endpoint for memory/
   semantic features. Separate from chat; can be a hidden request storm. INFERRED.
N. **Title/label/intent helpers.** local `derive_session_title`; not provider. 
O. **Health checks.** `health_checks.rs`, `provider_doctor` — provider health
   probes. Extra requests. VERIFIED.
P. **`provider_manages_tools` providers** (claude-cli, muse, alphacode): app
   avoids re-issuing tool results; fewer app requests but provider does its own
   internal calls. VERIFIED.
Q. **Failover fan-out.** `complete_with_failover`, `try_same_provider_account_failover`,
   `ProviderFailoverPrompt`, `offer_fallback`, guardrail reroute, `communicate`
   `MAX_NODE_FAILOVER_ATTEMPTS=2`×`MAX_RUN_FAILOVERS=16`, `MAX_DRIVER_OUTAGE`.
   **Retry/failover-class — left untouched.** VERIFIED.
R. **Empty-response / incomplete / stranded-tool / announced-tool / deferred-work
   retries.** re-issue requests. **Retry-class — left untouched.** VERIFIED.
S. **Re-emission / orphan tool repair.** synthetic `tool_result`, orphan→user,
   `[Error]`, `[Session interrupted]`, `TOOL_OUTPUT_MISSING_TEXT`, missing-output
   injection. Adds tokens; safety. *Fix:* avoid creating orphans upstream. VERIFIED.
T. **Duplicate / repeated identical requests.** `MultiProvider`'s `request_dedup`
   fingerprints and serializes concurrent identical dispatches, but the waiting
   dispatch still sends its own request afterwards; this protects against
   concurrency races but does not reduce total request count. `recover missing
   tool output` can also re-request. Suppressing or coalescing calls requires a
   separate correctness review.
U. **Streaming re-send after `saw_output`.** provider retry disabled after output;
   app-level `commit_partial_stream_for_continuation` + retry → re-send. VERIFIED.
V. **`RetryRollback`.** defined + consumers; **not emitted in production** in
   this snapshot. VERIFIED.
W. **Background tasks / `request_audit::spawn`.** background work attributed;
   can add requests. INFERRED.
X. **`gate` + `request_budget`** add *waiting*, not requests; reduce rate limiting
   already. VERIFIED.
Y. **`is_provider_busy_error` not `stream_retry_exhausted`** — classification
   gap (retry-class; noted only). VERIFIED.
Z. **See §5 for the full retry multiplier list** (all retry-class; unchanged).

**Candidates requiring measurement and product review:** B/C (avoid redundant
compaction triggers), F/G (validation/auth tests are explicitly user-invoked),
L/M (avoid re-injecting or re-embedding unchanged memory), S (stop creating
orphans), and T (logical-operation dedup only where idempotency is proven).
A and E are addressed as described above. Never suppress F/G without preserving
the explicit validation/auth-test behavior the user requested.

---

## 5. Retry layering — historical inventory with current-source update

(VERIFIED agent audit, historical). Layers: `send_with_retry`(MAX_ATTEMPTS=3,
clamp[1,8] at that audit, idempotent+`retry_non_idempotent`, conservative 429, hard-quota,
Retry-After/body hints, `MAX_RETRY_DELAY=180s`, `MAX_AUTOMATIC_WAIT=180s`) →
**tools/webfetch/websearch/scrapling + Gemini-unary**, NOT provider streaming;
**per-provider streaming loops** `stream_max_attempts=3`(clamp1..10), self-heal
one-shots, 429-not-provider-retried (Anthropic/OpenAI/OpenRouter/Copilot/ZCode/
Gemini), `saw_output`, fresh client, `stream_retry_limit_reached`, ClaudeCLI=5,
Antigravity 3×3(+2), Gemini 3, `RetryRollback`, `guard_stream`, idle timeouts,
`track_attempt_output`; **app-level** `MAX_PROVIDER_ERROR_CONTINUATION_ATTEMPTS=2`,
`stream_rate_limit_retry_budget`(1/**20 Alphax Free**), `MAX_CONTEXT_LIMIT_RETRIES=5`,
`MAX_INCOMPLETE=3`,`MAX_EMPTY=1`, context-limit & partial-commit, `retry_delay_for_error`
(cap180), `is_transient_provider_error`; **`is_provider_busy_error`**;
**failover** `RetryNextProvider`/`RetryAndMarkUnavailable`, `ProviderFailoverPrompt`,
same-provider account, `CrossProviderFailoverMode`, `network_retry`
(`wait_until_probably_online` unbounded), **TUI-local** `provider_busy`+
`network`+`schedule_pending_remote_retry=3`+credential breaker=3,
**subagent/plan** `communicate`, **transport** `gate`+`request_budget`. Anti-
nesting guards listed in §1. Gaps noted but **not changed**.

**Current stream retry source (2026-12-17).** User-requested streaming retry
ceiling remains 30 total attempts (initial request included):
`MAX_STREAM_ATTEMPTS = 30`, `stream_max_attempts()` clamps configuration to
`1..=30`, and the default configuration is 30. HTTP tools keep their separate,
shorter retry policy. A stream error already marked with
`STREAM_RETRY_LIMIT_PREFIX` is rejected by the turn-level continuation path, so
the exhausted 30-attempt provider loop does not start another 30-attempt loop.
The historical retry counts above predate this setting and should not be read
as current values.

---

## 6. Token waste per request (historical audit and applied fixes)

VERIFIED. Full resend; full `tools[]`; **Anthropic descriptions were UNCAPPED**
(OpenAI caps 1024); dynamic reminder/memory re-injection; tool-result replay;
`reasoning.encrypted_content` replay; `AnthropicThinking` replay; `ReasoningTrace`
not sent; output caps (`max_tokens`/`max_output_tokens` + thinking budget);
tool-result caps (30k + 48k + emergency 10k; images; OpenAI compaction 9.5M);
compaction; `system_static`/`dynamic`. **Nothing clamps total request body;
over-limit relies on provider error → compaction/413 recovery.**

### Historical applied fix (1.1.35)

`src/alphacode_provider_anthropic/mod.rs` — `format_tools` now applies
`alphacode_provider_core::tool_description::sanitize_tool_description` to
`tool.description` in **both** the OAuth-forwarded and standard paths
(same 1024-char cap + truncation marker + UTF-8-safe + trim + empty-collapse as
OpenAI). Strings already short are **unchanged**. Reduces per-request tokens for
over-long tool schemas (e.g. ~16 KB `swarm`). Added test
`format_tools_caps_overlong_descriptions_to_save_tokens`. **No retry change.**

### Remaining candidates (verify behavior before changing)

Cap/normalize more schema bytes; don't re-send unchanged memory; stop creating
orphans; consider logical-operation dedup; ensure Anthropic uses prompt caching
fully; keep volatile content last. Local default titles and cached catalog
refreshes are already implemented.

---

## 7. Speed / performance + parallelism

VERIFIED. **Parallel read-only tools already implemented:**
`alphacode_app_core::agent::parallel_tools::ExecutionPlan`, cap
`PARALLEL_READ_ONLY_CAP=10`, `ToolExecutionClass::ReadOnly`, order-preserving,
mutating/exclusive serialized; used by `turn_loops.rs` + `turn_streaming_mpsc/tool_batch.rs`.
`batch` tool `MAX_PARALLEL=20`, `MAX_CONCURRENT_READ_ONLY=10`, progress events.
`alphacode_agent_runtime::run_parallel` bounded `Semaphore`, panic-isolated,
cancel-aware, order-stable. `alphacode_base` async tool registry.
**Parallel file reads already work** (multiple `read` in one message run
concurrently; `batch`). **Command execution:** shell/mutating tools are
**serialized** (safe); parallel *read-only* shell not offered.
*Candidates to benchmark (not applied):* tune `PARALLEL_READ_ONLY_CAP`; add explicit
bounded parallel **read-only** command execution (no provider fan-out; tool
results return in one message → not extra provider requests); multi-path read in
one tool call; keep mutating/exclusive serialized. **Fewer provider round-trips
= fewer provider requests** (parallel tools in one assistant message = one extra
request, not N). Local async/`run_parallel` reduces wall-clock without touching
provider retry.

### Broader performance (INFERRED/VERIFIED mixed; not applied)

- **No sequential response cache**: equal requests are only serialized while
  in flight; they still dispatch sequentially. Don't cache model generations
  by content alone because identical prompts can be intentional and providers
  are stochastic. If request counts show accidental duplicate dispatches,
  carry an explicit logical request ID through the caller and deduplicate only
  that idempotent operation. (T)
- **Full conversation rebuild each iteration** (`messages_for_provider` every
  time); local cost; reduce rebuilds; leverage provider caching. 
- **`Session::provider_messages` cache exists** but wire bytes unchanged.
- **Anthropic has no server-side transcript**; OpenAI WS incremental is partial. 
- **Tool schema rebuild** mitigated by `cached_tools`, but wire bytes unchanged;
  schema normalization cost is local. 
- **SSE/stream parsing** buffered with caps (`append_sse_chunk`, `MAX_ERROR_BODY_BYTES`);
  already non-blocking.
- **Compaction trigger sensitivity** (0.85/0.95; cooldown 30s) tune to reduce
  both tokens and re-triggers. (B/C)
- **Gate/request_budget pacing** already limits concurrency (default 2 inflight,
  150ms spacing) → reduces 429s without extra requests. (X)
- **`network_retry::wait_until_probably_online` unbounded** + `MAX_AUTOMATIC_WAIT`
  interactions; retry-class; noted. 
- **Windows/TUI** specifics out of scope here.

---

## 8. Output: more informative + user-friendly (recommendations; not applied)

VERIFIED alphacode already emits rich events (`ConnectionPhase`, `Retrying`,
`StatusDetail`, `ServerEvent`, `BatchProgress`, `RetryRollback`, `TokenUsage`,
`Compaction`, `ModelChanged`, `ProviderFailoverPrompt`, `offer_fallback`,
`offer_guardrail_reroute`, `network_retry`, `PROVIDER_GUARDRAIL` vs
`PROVIDER_EMPTY_RESPONSE`, `RetryExhausted`, `is_alphax_free_bad_request`,
`explain_hard_provider_error`, `explain_unauthorized`, `push_bad_request_toast`,
`annotate_final_turn_error`, rate-limit toast `policy_with_tui_toast`).
**Candidate additive improvements (not applied; preserve retry behavior):**
- Show **per-request provider cost** accurately: requests-this-turn, tokens
  in/out, cache read/create, retries-used, useless-request count, compaction
  saved tokens. (`request_audit`, `TokenUsage`, KV-miss telemetry exist.)
- **Clearer messages** for: rate-limit (why + suggested wait + that work isn't
  lost; already `is_provider_busy` + `retry-after` + `offer_fallback`),
  context-limit→compaction, empty-response, guardrail/refusal + reroute,
  partial-stream resume, failover/account switch, model fallback,
  `request exceeds context`, 413, hard-quota vs temporary, credential failure.
- **Progress for parallel tools** (already `BatchProgress`) + summary.
- **Honest transparency**: never claim "done" without checking; surface what was
  capped/truncated (tool-result/output caps, tool-description truncation),
  what's retrying, what's not retried. 
- **Streaming-friendly rendering**; keep noise down; one final finished message.
These don't change provider request volume; they improve trust.

---

## 9. "Teach alphacode your knowledge"

This file is the durable knowledge artifact. Key invariants for future work:

1. **Measure calls per iteration and distinguish full-context from incremental
   transports.** Keep retry behavior unchanged in this release.
2. **Don't add extra provider calls** for title/validation/compaction unless they
   pay back in reduced future tokens; prefer local derivation; cache; opt-in.
3. **Don't create orphans / incomplete tool calls / dangling tool uses** — they
   force synthetic repair + extra tokens + possible re-emission.
4. **Cap outputs and schemas; trim tool results; don't re-inject unchanged
   memory; keep volatile content last for caching.**
5. **Parallel read-only work reduces round-trips, not provider retries; never
   parallelize mutating/exclusive tools; bound concurrency.**
6. **Use provider-native compaction + caching; don't invalidate cache casually.**
7. **Surface honest, informative output; never claim success without verifying.**

---

## 10. What was changed vs not

**Changed (this commit):** Anthropic `format_tools` tool-description cap + test
(retry-untouched); this document; release-note entry. **Unchanged:** all retry/
backoff/rate-limit/failover logic; request-size mechanics beyond §6; the other
§4 items (documented recommendations). 

**Verification policy:** the exact 1.1.35 tag must pass the full CI workflow
plus packaged clean-install checks before publication. Consult the release
workflow logs for actual results; this inventory is not a test certificate.
