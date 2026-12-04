# Alphacode audit: provider request volume, token waste, speed, and output

**Scope.** Preliminary code-review inventory of the single-package Cargo workspace `alphacode`
(`src/alphacode_*` are modules), originally reviewed at 1.1.34; the description cap is integrated into 1.1.35.
**Constraint honored:** *retry logic is NOT modified.* Nothing in
`src/alphacode_provider_core/retry.rs`, `retry_after.rs`, `transport.rs`, `gate.rs`,
`request_budget.rs`, `attempt_tracker.rs`, `failover.rs`, per-provider retry loops,
`maybe_continue_after_provider_error`, backoff, `stream_rate_limit_retry_budget`,
`MAX_*` retry constants, or the `is_transient*`/`is_provider_busy*` predicates was
changed. Findings about retry are reported as **diagnosis + recommendation only**.
The original review labels **VERIFIED** mean observed in source, not measured
production frequency or proof that a request is unnecessary. **INFERRED** items
are investigation candidates. This is not an exhaustive or measured root-cause
analysis. Provider behavior and source references must be rechecked before changes.

**Release scope:** only the description cap below changes provider payloads in
1.1.35. Retry, backoff, failover, and rate-limit recovery remain unchanged.
Required conversation history, tool schemas, and tool results must be preserved.
Validation, compaction, titles, and memory can provide useful product behavior;
being an additional request does not establish that a call is wasteful. Do not
cache or deduplicate inference responses without checking context, freshness,
side effects, and whether the user requested a distinct generation.

This document is also the "teach alphacode your knowledge" artifact: it records
how alphacode talks to providers, why it can hit rate limits, where requests are
wasted, and how to keep it fast — so future changes don't reintroduce waste.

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

**Retry behavior is preserved.** The code review found retry bounds and
anti-multiplication guards — `stream_retry_exhausted`,
`saw_output`, `requires_manual_retry`, `is_hard_quota_error`, `provider_manages_tools`,
`native_tool_started`, `attempted_*` once-flags, `tried_models`, unavailability TTL,
credential breaker, 429-not-provider-retried + app-level `stream_rate_limit_retry_budget`.
Per your instruction we leave it exactly as-is. The **useless/duplicate requests**
below are *extra requests*, which is what inflates counts on top of retry.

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

A. **Auto session title.** `alphacode_app_core/server/auto_title.rs:345`
   `provider.complete_simple(&prompt, TITLE_SYSTEM_PROMPT)`, gated by
   `should_auto_generate_title`. **Extra provider request per session.**
   *Fix:* derive title locally (`alphacode_base::todo::derive_session_title`, or
   first user message); make the model call opt-in / cheaper-model / once.
   VERIFIED. *(not changed — behavioral product call.)*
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
   Extra `/models` requests, not inference. *Fix:* cache + TTL; skip if nothing
   changed. VERIFIED.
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
T. **Duplicate / repeated identical requests.** no global request-dedup cache;
   `recover missing tool output` re-requests; app-level retry rebuilds identical
   request. **Any deduplication requires a separate correctness review.** VERIFIED.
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

**Candidates requiring measurement and product review:** A (auto-title→local), B/C (avoid
redundant compaction triggers), E (cache `/models`), F/G (gate validation/auth
tests), L/M (don't re-inject/embed unchanged), S (stop creating orphans), T
(add idempotent request dedup).

---

## 5. Retry layering — diagnosis only (UNCHANGED)

(VERIFIED agent audit.) **Not modified.** Layers: `send_with_retry`(MAX_ATTEMPTS=3,
clamp[1,8], idempotent+`retry_non_idempotent`, conservative 429, hard-quota,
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

---

## 6. Token waste per request (and the one applied fix)

VERIFIED. Full resend; full `tools[]`; **Anthropic descriptions were UNCAPPED**
(OpenAI caps 1024); dynamic reminder/memory re-injection; tool-result replay;
`reasoning.encrypted_content` replay; `AnthropicThinking` replay; `ReasoningTrace`
not sent; output caps (`max_tokens`/`max_output_tokens` + thinking budget);
tool-result caps (30k + 48k + emergency 10k; images; OpenAI compaction 9.5M);
compaction; `system_static`/`dynamic`. **Nothing clamps total request body;
over-limit relies on provider error → compaction/413 recovery.**

### Applied in this commit (retry-untouched)

`src/alphacode_provider_anthropic/mod.rs` — `format_tools` now applies
`alphacode_provider_core::tool_description::sanitize_tool_description` to
`tool.description` in **both** the OAuth-forwarded and standard paths
(same 1024-char cap + truncation marker + UTF-8-safe + trim + empty-collapse as
OpenAI). Strings already short are **unchanged**. Reduces per-request tokens for
over-long tool schemas (e.g. ~16 KB `swarm`). Added test
`format_tools_caps_overlong_descriptions_to_save_tokens`. **No retry change.**

### Recommended (not applied; verify behavior)

Cap/normalize more schema bytes; don't re-send unchanged memory; stop creating
orphans; cache `/models`; consider request-level idempotent dedup; make
auto-title local; ensure Anthropic uses prompt caching fully; keep volatile
content last.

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

- **No request-level dedup cache** → identical rebuilds resent; add in-turn
  idempotency key. (T)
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
