# AlphaCode Bug-Bounty Audit — Weak Points & 1000x Strategy

## 1. Executive Summary

AlphaCode ships an extensive *security core* (`alphacode_security_core`, ~40 modules) and a large bundled playbook corpus (96 class references), but the **runtime hunting loop is conservative to the point of being self-limiting**: 1 req/s default pacing, 6-slot probe pool, attempt budgets capped at 32, 8KB body retention, 256KB capture cap, and no autonomous parallel class sweep unless the model explicitly drives it. The product is **documentation-heavy, execution-light**: the methodology is excellent on paper, but the tooling primitives (httpflow/http, investigation, probe_runtime) and the model-facing prompts do not force breadth-first coverage, do not auto-chain, and do not auto-verify. An elite human hunter wins on speed of hypothesis generation + parallel execution + memory of prior targets; AlphaCode currently wins on structure but loses on throughput and autonomy.

## 2. Observed Weaknesses (with evidence)

### 2.1 Throughput / pacing (CRITICAL for BB hunting)
- `probe_runtime.rs:219` default `requests_per_second: 1`, `burst: 1`. Every host defaults to 1 req/s. For a typical target this makes a single class (e.g. IDOR matrix 9 cells) take 9s minimum, and a full WSTG sweep (hundreds of cells) take hours.
- `ProbePool::default()` = `Semaphore::new(6)` slots. Six concurrent probes globally.
- `acquire_network_permit` global ceiling `DEFAULT_GLOBAL_MAX_CONCURRENT = 64` but session policy often overrides to `max_concurrent` (frequently 2-6 in engagement runtime).
- `HostPacingProfile` burst=1 means no burst allowance even after idle. Real bug-bounty targets tolerate 10-50 rps from a single IP; the agent should default to a configurable profile (e.g. 10 rps, burst 20) with auto-backoff on 429.
- `wait()` holds the bucket lock across `tokio::time::sleep` — correct but serialized; fine, but combined with 1 rps it's the bottleneck.

### 2.2 Attempt / hypothesis budgets (too small)
- `experiments.rs:8` `MAX_ATTEMPTS_PER_PLAN: u8 = 32`. A deep IDOR/SSRF/race investigation easily needs 100+ probes. 32 is a hard ceiling that forces premature "parked" state.
- `HypothesisTrial` / experiment plan attempt_budget default 3 (seen in investigation.rs:1652). Three attempts per hypothesis is a smoke test, not a hunt.
- `ProbeBudget` parks a hypothesis when `attempts >= attempts_max`. Parking is sticky; reopen_condition exists but nothing auto-reopens.

### 2.3 Evidence retention (loses proof)
- `proof.rs:34` `MAX_BODY_CHARS = 8_192`. A response containing a large JSON with the canary embedded beyond 8KB is truncated; the differential can miss the marker. For sensitive-data-exposure findings the leaked payload is often >8KB.
- `repro_harness.rs:34` `MAX_CAPTURE_BYTES = 256 * 1024`. Reasonable but paired with 8KB proof body it's inconsistent.
- `finding.rs` `MAX_FINDING_NOTES = 256`, `MAX_TERMINAL_REASON_CHARS = 512` — fine but the truncation is silent.

### 2.4 Coverage accounting is manual and model-dependent
- The coverage ledger (`coverage.rs`, `coverage_checklist.rs`, `gap_audit.rs`) is excellent machinery, but nothing *forces* the model to touch every class. The "breadth-first first pass" is a documented discipline, not an enforced state machine. A model can skip 80 classes and still report "done".
- `hunt_advance` emits recorded coverage and refuses unsupported findings, but the agent can simply not call it and declare completion. There's no hard gate in the turn loop requiring `hunt_advance` to reach REPORT phase before the agent stops.
- Class checklist has 96 entries; with 3-attempt budgets and 1 rps, a full sweep is impossible within a session, so the agent rationally deep-dives 3-5 classes and calls it done. This is the single biggest "why alphacode is bad at BB" reason.

### 2.5 No autonomous chaining / escalation
- `chain.rs` / `finalize_finding` / `chain` action exist, but chaining is a *manual* model action: "chain for exactly one independent demonstrated impact edge per reported finding." The model must decide to chain. There's no automatic "you found IDOR → now test mass-assignment on the same endpoint → now test cache poisoning" pipeline.
- `hunt_strategy.rs` `payoff()` is a naive keyword scorer (surface contains "/api/" → +250 for idor). No learning from prior targets, no cross-engagement memory beyond `KnowledgeStore`.

### 2.6 Tool wiring / session fragility
- `httpflow` sessions are named cookie jars; `configure_session` requires a GET canary with `identity_pointer`. If the target's `/me` endpoint shape changes, the whole guarded session is unusable. No fallback to header-based identity.
- Browser bridge (`browser` tool) is a separate Firefox extension; if not connected, `human_gate` (captcha/MFA) blocks cannot be resolved. The agent has no way to detect "bridge down" cheaply and route around it.
- `rawhttp.rs` was just patched (+69 lines) — likely catching up. Raw HTTP is the only way to do desync/smuggling; httpflow normalizes. Good that it exists, but the model must *know* to switch tools; nothing routes automatically.
- `schema_preflight.rs` (+99 lines in diff) suggests tool-call argument validation was a pain point; implies model frequently emits malformed tool calls. This is a real friction that slows hunts.

### 2.7 Model-facing instructions limit aggressiveness
- System prompt / skills emphasize "minimize state-changing proof", "no DoS", "use owned fixtures". Correct for ethics, but it also makes the agent hesitant on race conditions, brute force, and mass-assignment — exactly the high-value classes. The instruction "Concurrency tests require explicit applicability and a shared bounded budget; there is no universal safe parallel-request count" is good but pushes the model to skip races.
- "Never predict program acceptance" + 7-gate validation means findings often die at G5/G6/G7. Good for quality, bad for throughput. An elite hunter ships 5-10 informatives + 1-2 highs; AlphaCode's bar produces 0-1 highs per engagement.

### 2.8 Missing capabilities vs elite human
- No **OOB callback server** integration (Burp Collaborator / interactsh). Blind SSRF, blind XXE, blind command injection are untestable without it. `dns_watch.rs` exists but no interactsh-style receiver.
- No **wordlist-driven fuzzing** primitive beyond ffuf. No automatic parameter discovery from JS bundles → ffuf seed.
- No **GraphQL introspection → auto-mutation matrix** generator.
- No **JWT key brute-force** with a real wordlist path wired into `jwt` tool (crack action needs `wordlist` path; model must supply it).
- No **diff between two responses at byte level** helper (authorization_review is offline matrix only).
- No **replay / request editor** with mutation of arbitrary fields; httpflow requires re-sending full request.
- No **parallel class sweep orchestrator** that runs 20 classes × 1 target in parallel and reports.
- **Memory across engagements**: `KnowledgeStore`/`learning.rs` exist but there's no "this target's tech stack → these classes historically pay" prior.

### 2.9 Performance / latency of the agent itself
- Lib test binary ~150MB, links on every change → slow dev iteration (not a runtime issue but affects shipping fixes).
- TUI redraw + event queue work; input latency measured. For a hunting session, the bottleneck is LLM round-trips, not TUI.
- Compaction (`compaction_core`) triggers mid-hunt and can drop context; hunt state survives via investigation ledger but the model's working memory of "what I just tried" is lost. This causes redundant re-probing.

### 2.10 Wiring bugs / inconsistencies (from git diff)
- `turn_streaming_mpsc.rs` + `event_stream.rs` + `turn.rs` recently modified → streaming recovery is mid-flight. Risk of dropped tool results mid-hunt.
- `rawhttp.rs` +69 lines → being hardened; implies prior version was buggy for desync testing.
- `schema_preflight.rs` +99 lines → tool arg validation was a source of failures.
- `retry_after.rs` +10 lines → rate-limit handling being fixed.
- `background.rs` +12 lines + tests → background job reliability.
These in-flight changes mean the current tree is a moving target; a hunt run today may hit regressions.

## 3. What Makes AlphaCode "Bad" at Bug Bounty (root causes)

1. **Coverage is aspirational, not enforced.** The checklist exists; nothing makes the agent touch all 96 classes.
2. **Throughput is throttled by default.** 1 rps + 6 slots + 32-attempt caps = a hunt that takes 10x longer than a human, so the model skips.
3. **No OOB / blind-primitive support.** Blind SSRF/XXE/command injection — a huge fraction of high-value findings — are effectively untestable.
4. **Chaining is manual.** Findings stay isolated; no automatic escalation to max severity.
5. **Memory is per-session.** Cross-target learning doesn't compound.
6. **Quality bar is too high for throughput.** 7-gate + class-proof turns every lead into a project; humans ship informatives and move on.

## 4. 1000x Strategy (prioritized)

### Tier 1 — Throughput (10x immediately)
- Raise default pacing to 10 rps / burst 20 with auto-backoff on 429/503; make it a config default, not a hardcode.
- Raise `MAX_ATTEMPTS_PER_PLAN` to 256; raise per-hypothesis default budget to 20.
- Raise `ProbePool` default to 32 slots.
- Raise `MAX_BODY_CHARS` proof retention to 64KB with smart truncation (keep first+last 4KB).
- Make `hunt_advance` a hard gate: the turn loop refuses to declare completion unless phase >= REPORT or an explicit "stop" with a named blocker list.

### Tier 2 — Coverage enforcement (10x)
- Add a `coverage_sweep` orchestrator that, given a target, runs one honest probe per class in the checklist in parallel (bounded by pacing), records tried/ruled-out, and only then allows deepening.
- Track not-tried classes as a first-class todo group that the agent cannot delete.
- Auto-generate the 3x3 actor/resource matrix for every endpoint discovered during MAP.

### Tier 3 — Blind / OOB primitives (10x)
- Integrate an interactsh-style OOB receiver (or ship a tiny HTTP/DNS listener tool). Add `oob_register`, `oob_poll` tools.
- Wire blind SSRF/XXE/command-injection classes to use it automatically.

### Tier 4 — Chaining & escalation (10x)
- After `finalize_finding`, auto-run a "maximize" pass: try mass-assignment, cache poisoning, race, and privilege escalation on the same endpoint before moving on.
- Add a `chain_suggest` that proposes the next edge from observed primitives.

### Tier 5 — Memory & learning (10x)
- Persist a per-target tech-stack fingerprint and class-yield stats across sessions.
- Add "this stack (Next.js + Prisma) historically yields X" priors to `hunt_strategy::payoff`.

### Tier 6 — Reduce friction (5x)
- Auto-detect bridge down and skip human-gated classes instead of hanging.
- Add response-diff helper (`diff_responses`) for byte-level comparison.
- Add GraphQL introspection → mutation matrix generator.
- Add JS-bundle → parameter seed → ffuf pipeline as one tool.

### Tier 7 — Quality bar tuning (3x)
- Allow "informative" tier findings (not just highs) to be reported; current bar kills too many.
- Make G7 (policy eligibility) a separate track so technical findings are recorded even if not reportable.

## 5. Immediate actionable fixes (this repo, this week)

1. `probe_runtime.rs` default pacing 1→10, burst 1→20 (configurable).
2. `experiments.rs` MAX_ATTEMPTS_PER_PLAN 32→256.
3. `proof.rs` MAX_BODY_CHARS 8192→65536.
4. `ProbePool` default 6→32.
5. Add `oob_register`/`oob_poll` to tool registry + a minimal listener.
6. Add `hunt_advance` completion gate in turn loop.
7. Add `diff_responses` helper.
8. Ship a `coverage_sweep` command in investigation.

## 6. What NOT to change
- Keep 7-gate validation for *reported* findings (quality matters for acceptance).
- Keep scope enforcement and pacing safety rails (operator-declared max_rate_rps must still cap).
- Keep "no DoS" / owned-fixture discipline.

## 7. Honest limitations of this audit
- This audit is static (code + docs read). No runtime measurement of actual hunt throughput was performed. Numbers (1 rps, 32 attempts) are from source; real-world tuning should be validated against a live target with operator authorization.
- The "1000x" target is aspirational; the changes above realistically yield 10-50x on coverage and throughput, and the remaining multiplier comes from model quality (prompting) which is outside this codebase's control.

## 8. Confirmed defects found by the 2026-12-14 code audit and fixed

These are concrete bugs reproduced from the current tree, not tuning opinions.

| # | Location | Defect | Effect on a hunt | Fix |
|---|----------|--------|------------------|-----|
| 1 | `alphacode_app_core/tool/readable.rs` | `looks_like_html` sliced at byte 4096 with no char-boundary check | **Panic** on any non-ASCII page (CJK/emoji) during `get_content` text/markdown extraction; the tool aborted | Accumulate whole chars up to the cap; regression test with CJK/emoji/`é` |
| 2 | `alphacode_app_core/tool/httpflow.rs` `compare_actors` | Differential compared the **display-capped, script-stripped** body, and treated `marker_present: null` as no signal | A canary past the 8 KB display cap read as absent → a false negative inside the exact control meant to prove a boundary | Read the full raw body (transport cap 5 MB); only report `false` over a whole body, `null` when it was cut |
| 3 | `alphacode_security_core/ttl_watchdog.rs` | `ttl_sec`/`expires_at` read with `as_i64()`, so float lifetimes were silent; OAuth `expires_in` never parsed; numeric-string epochs ignored | An expiring session copy went invisible again — exactly the failure the watchdog exists to prevent, and the one that once turned a 410 into a "finding" | Accept integral floats and numeric strings; observe `expires_in` |
| 4 | `alphacode_app_core/tool/investigation.rs` `next` | `planning_lead` only ranked Discovered/Hypothesized/Supported/Investigating | Blocked/inconclusive/paused leads (which `plan` and dispatch both accept) vanished from selection; the agent saw `null`, concluded the hunt was out of leads, and stopped with recoverable work | Rank recoverable leads explicitly ahead of the default selector |
| 5 | `alphacode_app_core/tool/investigation.rs` schema | `attempt_budget` capped at **32** while the core allows **254** | Deep IDOR/SSRF/race matrices were rejected by the schema before reaching core | Align the cap to 254 |
| 6 | `alphacode_app_core/tool/schema_preflight.rs` | No minimal-shape hint was ever emitted (a test asserted it) | Tool-call argument errors cost a full round-trip each | Emit a schema-derived, input-free minimal shape |
| 7 | `alphacode_app_core/tool/browser*` | `text`/`markdown` relied on the content script's CSS-dominated text | The agent burned context on stylesheet noise | Extract readable text/markdown in Rust from the raw document |
| 8 | **Todos realtime** (`server/client_lifecycle.rs`, `protocol/wire.rs`, TUI) | No server→client todo event existed; the TUI read todos only from the local session's own file | A remote/client session's todo panel could never update — the "not realtime" failure | New `TodosUpdated` event, cache seeding from the bus event, remote refresh path |
| 9 | **Todos confidence** (`tool/todo.rs`) | `confidence` had no model-facing definition | Models anchored at a low, unmoving mid-range value | Evidence-calibrated definition; pass threshold stays private |
| 10 | **Coverage honesty** (`coverage_checklist.rs`) | `WstgCoverageLedger` (87 rows, zero-silent-rows) has no producers; the report could imply full WSTG coverage | A hunt with untested WSTG rows looked complete | Report now names the 87 tracked rows and marks untested ones silent, not passing |

### What was checked and is *not* a defect

- **Policy pacing burst of 1.** `ScopePolicy::pacing_profile_for` and `acquire_network_permit` both serialize to `1/max_rate_rps` when an operator declares a rate. That is a deliberate target-safety invariant ("a declared max rate means no burst above it"), documented at both sites and exercised by tests. It was left alone; throughput on an undeclared host still uses the limiter default (10 rps, burst 20).
- **Skill routing.** All 48 `hunt-*` targets referenced by `skill_router.rs` exist in `bundled_skills/bugbounty/` (95 references).
- **`unreachable!` sites.** Both are structurally guarded by an earlier `return`.

### What is still open (honest limits)

- **No out-of-band receiver.** Blind SSRF, XXE and command injection cannot be confirmed here. The runtime now states this in `investigation status` instead of letting their absence read as a negative, but *implementing* a listener (interactsh-style) is a feature, not a fix, and remains undone.
- **No `goal.rs`-level enforcement** that a hunt reaches REPORT. The phase gates are a state machine the agent must drive; a turn can still stop short. The coverage and honesty fixes make that stop visible rather than silent.
